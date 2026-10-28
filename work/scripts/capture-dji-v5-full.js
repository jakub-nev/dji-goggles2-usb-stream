// capture-dji-v5-full.js — Full payload dump for Phase 6 transformation analysis
// Dumps complete frame payloads to /data/local/tmp/dji-full.bin via Frida File API

var VID = 0, CTRL = 0, OUT = 0;
var fileFailed = false;
var outfile = null;

// Try opening output file (raw binary with magic header)
try {
    var mf = new Uint8Array([0x44,0x4A,0x49,0x46,0x55,0x4C,0x4C,0x01]); // "DJIFULL\x01"
    outfile = new File("/sdcard/dji-full.bin", "wb");
    outfile.write(mf);
    console.log("[V5] Output: /data/local/tmp/dji-full.bin (MAGIC OK)");
} catch(e) {
    console.log("[V5] FILE FAILED: " + e.message);
    fileFailed = true;
}

function dumpFrameToBin(fn, dp, len) {
    if (fileFailed || !outfile) return;
    try {
        // Header: frame_num(4 LE) + payload_len(4 LE) = 8 bytes
        var hdr = new Uint8Array(8);
        hdr[0] = fn & 0xFF; hdr[1] = (fn>>8) & 0xFF;
        hdr[2] = (fn>>16) & 0xFF; hdr[3] = (fn>>24) & 0xFF;
        hdr[4] = len & 0xFF; hdr[5] = (len>>8) & 0xFF;
        hdr[6] = (len>>16) & 0xFF; hdr[7] = (len>>24) & 0xFF;
        outfile.write(hdr);
        outfile.write(dp.readByteArray(len));
    } catch(e) {
        console.log("[V5] BIN WRITE ERR: " + e.message);
        fileFailed = true;
        try { outfile.close(); } catch(e2){}
        // Attempt reopen for append
        try {
            outfile = new File("/sdcard/dji-full.bin", "ab");
            fileFailed = false;
        } catch(e3) { fileFailed = true; }
    }
}

// Parse DJI link header from USB payload
function parseHeader(dp, len) {
    if (len < 73) return null;
    try {
        return {
            lmagic: dp.add(8).readU8(0),
            ltype: dp.add(9).readU8(0),
            lsub: dp.add(10).readU8(0),
            psize: dp.add(11).readU16(),
            b13: dp.add(13).readU8(0),
            seq: dp.add(15).readU8(0),
            b31: dp.add(31).readU8(0),
            b39: dp.add(39).readU8(0),
            b43: dp.add(43).readU8(0),
            imagic: dp.add(44).readU32(),
            b55: dp.add(55).readU8(0),
            b56: dp.add(56).readU8(0),
            b71: dp.add(71).readU8(0),
            b72: dp.add(72).readU8(0),
            b73: dp.add(73).readU8(0),
            b74: dp.add(74).readU8(0),
            payloadPtr: dp.add(73),
        };
    } catch(e) { return null; }
}

// Hex dump a range of bytes from payload
function pdump(dp, start, count) {
    if (count > 128) return "";
    var p = [];
    for (var i = 0; i < count; i++) {
        var b = dp.add(start + i).readU8(0);
        p.push("0123456789abcdef".charAt((b>>4)) + "0123456789abcdef".charAt(b&0xF));
    }
    return p.join(" ");
}

// Hook AoaServicePort::SendData (proven working approach from v3)
var djiLib = Process.getModuleByName("libdjisdk_datalink.so");
if (!djiLib) {
    console.log("[V5] libdjisdk_datalink.so NOT FOUND — trying alternate names...");
    // Try other possible names
    var tryNames = ["libUE4.so", "libunity.so", "libc++.so", "libutils.so"];
    for (var i in tryNames) {
        try {
            var m = Process.getModuleByName(tryNames[i]);
            if (m) console.log("[V5] Found: " + tryNames[i] + " @ " + m.base);
        } catch(e) {}
    }
}

if (djiLib) {
    djiLib.enumerateExports().forEach(function(exp) {
        var name = exp.name || "";
        if ((name.indexOf("AoaServicePort") !== -1 && name.indexOf("SendData") !== -1 &&
             exp.type === "function") ||
            (name === "AoaServicePort::SendData")) {
            console.log("[V5] Hooking: " + name + " @" + exp.address);
            Interceptor.attach(exp.address, {
                onEnter: function(args) {
                    var len = args[3].toInt32();
                    var data = args[2];

                    if (len > 0 && len < 50*1024*1024) {
                        OUT++;
                        var dlid = "(?)";
                        try { dlid = args[1].readUtf8String() || "(null)"; } catch(e){}
                        if (dlid === "(?)" || !dlid) {
                            try {
                                var b0 = args[1].readU8(0);
                                if (b0 > 0x20 && b0 < 0x80) dlid = "char:" + String.fromCharCode(b0);
                            } catch(e2){}
                        }

                        if (len > 500) {
                            // === VIDEO FRAME ===
                            VID++;

                            // Full payload to binary file
                            dumpFrameToBin(VID, data, len);

                            // Header analysis + sampled payload bytes
                            var h = parseHeader(data, len);
                            if (h) {
                                console.log("[VID#" + VID + "] len=" + len +
                                    " dlid=" + dlid +
                                    " seq=0x" + h.seq.toString(16) +
                                    " b72=0x" + h.b72.toString(16) +
                                    " b73=0x" + h.b73.toString(16) +
                                    " b43=0x" + h.b43.toString(16) +
                                    " b55=0x" + h.b55.toString(16) +
                                    " b56=0x" + h.b56.toString(16));

                                // Dump payload regions: bytes 73-128, 200-256, and samples at offsets 1K, 4K, 8K
                                console.log("  pay[73-128] : " + pdump(data, 73, 56));

                                // Sample payload at regular intervals (to detect repeating keystream)
                                var samples = [200, 500, 1024, 2048, 4096, 8192, 16384];
                                for (var j = 0; j < samples.length; j++) {
                                    if (samples[j] < len) {
                                        console.log("  pay[" + samples[j] + "]      = 0x" +
                                            data.add(samples[j]).readU8(0).toString(16));
                                    }
                                }
                            } else {
                                console.log("[VID#" + VID + "] too short or parse fail");
                            }
                        } else {
                            // === CONTROL FRAME ===
                            CTRL++;
                            if (CTRL <= 100 || CTRL % 500 === 0) {
                                console.log("[CTL#" + CTRL + "] " + dlid + " len=" + len);
                                if (len < 256) {
                                    try { console.log("  " + pdump(data, 0, len)); } catch(e){}
                                }
                            }
                        }
                    }
                },
                onLeave: function(retval) {}
            });
        }
    });
}

// Also hook Handler::handleMessage for frame type tracking
try {
    var ue4 = Process.getModuleByName("libUE4.so");
    if (ue4) {
        ue4.enumerateExports().forEach(function(exp) {
            var n = exp.name || "";
            // Look for handlers that mention "Frame" or "Message"
            if ((n.indexOf("Handler") !== -1 && n.indexOf("handleMessage") !== -1) ||
                (n.indexOf("Frame") !== -1 && n.indexOf("Handler") !== -1)) {
                console.log("[V5] Handler: " + n + " @" + exp.address);
            }
        });
    }
} catch(e) {}

// Stats interval
setInterval(function() {
    console.log("[STATS] OUT=" + OUT + " VID=" + VID + " CTL=" + CTRL + " fileFailed=" + fileFailed);
}, 20000);

console.log("[V5] Script loaded. Waiting for frames...");
