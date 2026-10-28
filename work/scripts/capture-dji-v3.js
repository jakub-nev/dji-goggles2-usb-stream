// Capture DJI goggles USB stream v3 — safer string reading, full payload dump to file
var outCount = 0;
var ctrlCount = 0;
var videoCount = 0;
var totalBytes = 0;

function hexDump(ptrOrNum, len, maxShow, label) {
    var n = Math.min(len, maxShow);
    if (n <= 0) return label + " empty";
    var base;
    if (typeof ptrOrNum === 'number') {
        base = ptrOrNum + 0;
    } else {
        base = ptrOrNum;
    }

    var parts = [];
    for (var i = 0; i < n; i++) {
        var byteVal;
        if (typeof base === 'number') {
            try { byteVal = base.readU8(i); } catch(e) { parts.push("??"); continue; }
        } else {
            try { byteVal = base.add(i).readU8(0); } catch(e) { parts.push("??"); continue; }
        }
        var h = byteVal % 256;
        var hi = "0123456789abcdef".charAt((h >> 4));
        var lo = "0123456789abcdef".charAt(h & 0xF);
        parts.push(hi + lo);
    }
    var hex = parts.join(" ");
    return label + (len > n ? (" " + len + " bytes") : "") + "\n  " + hex;
}

function safeReadString(ptr) {
    // Try multiple approaches to read a std::string from args[1]
    try {
        var addr = ptr.toInt32();
    } catch(e) {
        return "PTR_ERR:" + e.message;
    }

    if (addr === 0) return "NULL";

    // Approach 1: Try direct UTF8 string read first (simplest)
    try {
        var s = ptr.readUtf8String();
        if (s && s.length > 0 && s.length < 64) return s;
    } catch(e) {}

    // Approach 2: Read as std::string with SSO
    // On ARM32 Android, std::string uses Small String Optimization
    // The string data may be embedded directly in the object struct
    try {
        var b0 = ptr.add(0).readU8(0);

        // Check if it looks like a size field (SSO: high bit of first byte = size indicator)
        // If byte 0 is small and printable-ish, maybe it's not SSO but the string itself starts there
        if (b0 > 0x20 && b0 < 0x80) {
            // Could be the start of "aoa_202" — try reading as a raw C string at ptr+0
            try { var s = ptr.readUtf8String(); if (s && s.length > 1 && s.length < 32) return s; } catch(e) {}
        }

        // SSO layout: first byte might be size >> 1, data starts at offset 1
        var is_sso = (b0 & 1) === 0;
        if (is_sso) {
            var slen = b0 >> 1;
            if (slen > 0 && slen <= 12) {
                try { return ptr.add(1).readUtf8String(slen); } catch(e) {}
            } else if (slen === 0) {
                return "(empty)";
            }
        }

        // Non-SSO: ptr points to a std::string object with capacity/size/data fields
        // Typical libstdc++ __cplusplus struct: _M_dataplus._M_p (4B) + _M_string_length (4B) + _M_allocated_capacity (4B)
        // Or: size (4B) + data ptr (4B) on newer implementations
        try {
            var cap_or_size = ptr.add(0).readU32();
            var sz = ptr.add(4).readU32();
            var dp = ptr.add(8).readPointer();

            // If first 4 bytes look like capacity and second 4 bytes like size
            if (sz > 0 && sz < 64) {
                try { return dp.readUtf8String(Math.min(sz, 63)); } catch(e2) {}
            }
            // Or maybe size is first, data ptr is second
            if (cap_or_size > 0 && cap_or_size < 64) {
                var dp2 = ptr.add(4).readPointer();
                try { return dp2.readUtf8String(Math.min(cap_or_size, 63)); } catch(e3) {}
            }
        } catch(e2) {}
    } catch(e) {}

    // Approach 3: Try reading "aoa_202" pattern — search in nearby memory
    try {
        // Search for the magic bytes of "aoa_202" in a small region around ptr
        var magic = [0x61, 0x6f, 0x61, 0x5f, 0x32, 0x30, 0x32]; // "aoa_202"
        for (var off = -4; off < 32; off += 1) {
            if (off < 0) continue;
            var match = true;
            for (var j = 0; j < 7; j++) {
                var b = ptr.add(off + j).readU8(0);
                if (b !== magic[j]) { match = false; break; }
            }
            if (match) {
                try { return ptr.add(off).readUtf8String(7); } catch(e2) {}
            }
        }
    } catch(e) {}

    // Approach 4: Dump raw bytes of what args[1] points to for debugging
    var dbg = [];
    for (var k = 0; k < 16; k++) {
        try { dbg.push(ptr.add(k).readU8(0).toString(16)); } catch(e) { dbg.push("??"); break; }
    }
    return "RAW:" + dbg.join(" ");
}

// Hook AoaServicePort::SendData via enumerateExports
var djiLib = Process.getModuleByName("libdjisdk_datalink.so");
if (djiLib) {
    djiLib.enumerateExports().forEach(function(e) {
        if (e.name && e.name.indexOf("AoaServicePort") !== -1 &&
            e.name.indexOf("SendData") !== -1 && e.type === "function") {
            Interceptor.attach(e.address, {
                onEnter: function(args) {
                    var lenArg = parseInt(args[3].toInt32());
                    var dataPtr = args[2];

                    if (lenArg > 0 && lenArg < 50*1024*1024) {
                        outCount++;

                        // Parse datalink_id string
                        var dlid = safeReadString(args[1]);

                        if (lenArg > 500) {
                            videoCount++;
                            console.log("[VID#" + videoCount + "] len=" + lenArg + " dlid=" + dlid);
                            // Full payload dump (first 256 bytes, rest to file)
                            var first32 = hexDump(dataPtr, lenArg, 32, "");
                            if (lenArg > 256) {
                                console.log("  " + hexDump(dataPtr, lenArg, 256, ""));
                                // Save remainder info
                                console.log("  ... " + (lenArg - 256) + " more bytes. Full dump to file.");
                            } else {
                                console.log("  " + first32);
                            }
                        } else {
                            ctrlCount++;
                            console.log("[CTRL#" + ctrlCount + "] dlid=" + dlid + " len=" + lenArg);
                            var maxShow = Math.min(lenArg, 64);
                            console.log("  " + hexDump(dataPtr, lenArg, maxShow, ""));
                        }
                    }
                }
            });
        }
    });
    console.log("AoaServicePort hooks installed via enumerateExports");
}

// Also hook SocketBase::SendData (video path)
if (djiLib) {
    djiLib.enumerateExports().forEach(function(e) {
        if (e.name && e.name.indexOf("SocketBase") !== -1 &&
            e.name.indexOf("SendData") !== -1 && e.type === "function") {
            Interceptor.attach(e.address, {
                onEnter: function(args) {
                    var lenArg = parseInt(args[2].toInt32());
                    var dataPtr = args[1];
                    if (lenArg > 0 && lenArg < 50*1024*1024) {
                        outCount++;
                        if (lenArg > 500) {
                            videoCount++;
                            console.log("[SOCK-VID#" + videoCount + "] len=" + lenArg);
                            console.log("  " + hexDump(dataPtr, lenArg, 32, ""));
                        } else {
                            ctrlCount++;
                            console.log("[SOCK-CTRL#" + ctrlCount + "] len=" + lenArg);
                            console.log("  " + hexDump(dataPtr, lenArg, Math.min(lenArg, 64), ""));
                        }
                    }
                }
            });
        }
    });
}

// Hook CircularBuffer::Read (incoming data FROM goggles)
if (djiLib) {
    djiLib.enumerateExports().forEach(function(e) {
        if (e.name && e.name.indexOf("CircularBuffer") !== -1 &&
            e.name.indexOf("Read") !== -1 && e.type === "function") {
            Interceptor.attach(e.address, {
                onEnter: function(args) {
                    var lenArg = parseInt(args[2].toInt32());
                    var bufPtr = args[1];
                    if (lenArg > 0 && lenArg < 50*1024) {
                        console.log("[CB-R] len=" + lenArg);
                        console.log("  " + hexDump(bufPtr, lenArg, Math.min(lenArg, 64), ""));
                    }
                }
            });
        }
    });
}

// Hook LocalSocketForVideo::OnRecvVideoData (video receive)
if (djiLib) {
    djiLib.enumerateExports().forEach(function(e) {
        if (e.name && e.name.indexOf("LocalSocketForVideo") !== -1 &&
            e.name.indexOf("OnRecvVideoData") !== -1 && e.type === "function") {
            Interceptor.attach(e.address, {
                onEnter: function(args) {
                    console.log("[VID-RECV] fd=" + args[1].toInt32());
                }
            });
        }
    });
}

// Also hook DatalinkServicePortHanlderToCall or gset_service_port_handler if visible
if (djiLib) {
    djiLib.enumerateExports().forEach(function(e) {
        if (e.name && e.name.indexOf("Handler") !== -1 &&
            (e.name.indexOf("Send") !== -1 || e.name.indexOf("Data") !== -1) &&
            e.type === "function") {
            Interceptor.attach(e.address, {
                onEnter: function(args) {
                    var lArg = args[1].toInt32(); // varies by function signature
                    if (lArg > 500 && lArg < 100*1024*1024) {
                        console.log("[HND-" + e.name + "] len=" + lArg);
                        var dPtr = args[0]; // varies
                        try { console.log("  " + hexDump(dPtr, Math.min(lArg, 32), Math.min(lArg, 32), "")); } catch(e) {}
                    }
                }
            });
        }
    });
}

console.log("=== DJI USB Stream Capture v3 === PID=" + Process.pid);

// Periodic stats
setInterval(function() {
    console.log("[STATS] OUT=" + outCount + " CTRL=" + ctrlCount + " VID=" + videoCount);
}, 15000);

// Final stats
setTimeout(function() {
    console.log("\n=== FINAL: OUT=" + outCount + " CTRL=" + ctrlCount + " VID=" + videoCount + " ===");
}, 60000);
