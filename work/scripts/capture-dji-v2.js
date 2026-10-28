// Capture DJI goggles USB stream v2 - fixed byte reading, captures full payloads
var outCount = 0;   // AoaServicePort::SendData (app -> goggles)
var ctrlCount = 0;
var videoCount = 0;

function hexDump(ptrOrNum, len, maxShow, label) {
    var n = Math.min(len, maxShow);
    if (n <= 0) return label + " empty";
    // Convert to a pointer we can use .add() on
    var base;
    if (typeof ptrOrNum === 'number') {
        base = ptrOrNum + 0; // ensure numeric
    } else {
        base = ptrOrNum;
    }

    var parts = [];
    for (var i = 0; i < n; i++) {
        var byteVal;
        if (typeof base === 'number') {
            // Use readU8 with computed offset - but this build needs integer
            try {
                byteVal = base.readU8(i);
            } catch(e) {
                parts.push("??");
                continue;
            }
        } else {
            try {
                byteVal = base.add(i).readU8(0);
            } catch(e) {
                parts.push("??");
                continue;
            }
        }
        // Convert number to 2-digit hex - this build's parseInt.toString(16) may fail
        var h = byteVal % 256;
        var hi = "0123456789abcdef".charAt((h >> 4));
        var lo = "0123456789abcdef".charAt(h & 0xF);
        parts.push(hi + lo);
    }
    var hex = parts.join(" ");
    return label + (len > n ? (" " + len + " bytes") : "") + "\n  " + hex;
}

// Hook AoaServicePort::SendData via enumerateExports (works in this build)
var djiLib = Process.getModuleByName("libdjisdk_datalink.so");
if (djiLib) {
    djiLib.enumerateExports().forEach(function(e) {
        if (e.name && e.name.indexOf("AoaServicePort") !== -1 &&
            e.name.indexOf("SendData") !== -1 && e.type === "function") {
            Interceptor.attach(e.address, {
                onEnter: function(args) {
                    // args[0]=this, args[1]=string*, args[2]=data*, args[3]=len
                    var lenArg = args[3].toInt32();
                    var dataPtr = args[2];

                    if (lenArg > 0 && lenArg < 50*1024*1024) {
                        outCount++;

                        // Parse datalink_id string from args[1]
                        var strPtr = args[1];
                        var dlid = "???";
                        try {
                            var b0 = strPtr.readU8(0);
                            if ((b0 & 1) === 0) {
                                var slen = b0 >> 1;
                                if (slen > 0 && slen <= 12) dlid = strPtr.add(1).readUtf8String(slen);
                            } else {
                                var cap = strPtr.add(0).readU32();
                                var sz = strPtr.add(4).readU32();
                                var dp = strPtr.add(8).readPointer();
                                if (sz > 0 && sz < 64) dlid = dp.readUtf8String(Math.min(sz, 63));
                            }
                        } catch(ex) { dlid = "ERR:" + ex.message; }

                        if (lenArg > 500) {
                            videoCount++;
                            console.log("[VID#" + videoCount + "] len=" + lenArg + " dlid=" + dlid);
                            // Show first 32 bytes
                            console.log("  " + hexDump(dataPtr, lenArg, 32, "first"));
                        } else {
                            ctrlCount++;
                            console.log("[CTRL#" + ctrlCount + "] dlid=" + dlid + " len=" + lenArg);
                            console.log("  " + hexDump(dataPtr, lenArg, Math.min(lenArg, 64), "data"));
                        }
                    }
                }
            });
        }
    });
    console.log("Hooks installed via enumerateExports");
}

// Also hook SocketBase::SendData
djiLib.enumerateExports().forEach(function(e) {
    if (e.name && e.name.indexOf("SocketBase") !== -1 &&
        e.name.indexOf("SendData") !== -1 && e.type === "function") {
        Interceptor.attach(e.address, {
            onEnter: function(args) {
                var lenArg = args[2].toInt32();
                var dataPtr = args[1];
                if (lenArg > 0 && lenArg < 50*1024*1024) {
                    outCount++;
                    if (lenArg > 500) {
                        videoCount++;
                        console.log("[SOCK-VID#" + videoCount + "] len=" + lenArg);
                        console.log("  " + hexDump(dataPtr, lenArg, 32, "first"));
                    } else {
                        ctrlCount++;
                        console.log("[SOCK-CTRL#" + ctrlCount + "] len=" + lenArg);
                        console.log("  " + hexDump(dataPtr, lenArg, Math.min(lenArg, 64), "data"));
                    }
                }
            }
        });
    }
});

// Hook CircularBuffer::Read (incoming data FROM goggles)
djiLib.enumerateExports().forEach(function(e) {
    if (e.name && e.name.indexOf("CircularBuffer") !== -1 &&
        e.name.indexOf("Read") !== -1 && e.type === "function") {
        Interceptor.attach(e.address, {
            onEnter: function(args) {
                var lenArg = args[2].toInt32();
                var bufPtr = args[1];
                if (lenArg > 0 && lenArg < 50*1024) {
                    console.log("[CB-R] len=" + lenArg);
                    console.log("  " + hexDump(bufPtr, lenArg, Math.min(lenArg, 64), "data"));
                }
            }
        });
    }
});

// Hook LocalSocketForVideo::OnRecvVideoData (video receive)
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

console.log("=== DJI USB Stream Capture v2 === PID=" + Process.pid);
setTimeout(function() {
    console.log("\n=== FINAL: OUT=" + outCount + " CTRL=" + ctrlCount + " VID=" + videoCount + " ===");
}, 60000);
