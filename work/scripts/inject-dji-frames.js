// inject-dji-frames.js — Synthetic frame injection test for DJI Virtual Flight Protocol
// Injects constructed frames via AoaServicePort::SendData to validate our complete header mapping

var OUT = 0;
var VID = 0;
var CTL = 0;
var injected_count = 0;
var sendDataHook = null;
var djiModule = null;

// ─── Frame Construction ────────────────────────────────────────────────

/**
 * Construct a synthetic DJI frame with our complete header mapping.
 * Returns a NativePointer to memory containing the frame.
 */
function construct_frame(frame_counter, b73_type) {
    // Typical video frame size from our analysis (~21KB)
    var total_size = 21500;
    var buf = Memory.alloc(total_size);
    var p = buf; // pointer arithmetic base

    // === DUML Outer Header (bytes 0-44) ===

    // Bytes 0-3: DUML magic (constant)
    p.add(0).writeU8(0x55);
    p.add(1).writeU8(0xCC);
    p.add(2).writeU8(0x4A);
    p.add(3).writeU8(0x57);

    // Bytes 4-5: Payload size (LE16) = total - 45 (inner header starts at 45)
    var payload_size = total_size - 45;
    p.add(4).writeU16(payload_size & 0xFFFF);

    // Bytes 6-7: Padding
    p.add(6).writeU8(0x00);
    p.add(7).writeU8(0x00);

    // Bytes 8-10: Link header constant
    p.add(8).writeU8(0x55);
    p.add(9).writeU8(0x18);
    p.add(10).writeU8(0x08);

    // Byte 11: Often 0xFC
    p.add(11).writeU8(0xFC);

    // Bytes 12-13: Unknown (zeros)
    p.add(12).writeU8(0x00);
    p.add(13).writeU8(0x00);

    // Byte 14: Protocol version?
    p.add(14).writeU8(0x60);

    // Byte 15: Sequence counter (cycles 0-255)
    p.add(15).writeU8(frame_counter & 0xFF);

    // Byte 16: Frame type metadata
    p.add(16).writeU8(0x1A);

    // Bytes 17-20: Padding/metadata
    p.add(17).writeU8(0x1A);
    p.add(18).writeU8(0x00);
    p.add(19).writeU8(0x00);
    p.add(20).writeU8(0x00);

    // Bytes 21-24: Protocol flags
    p.add(21).writeU8(0x02);
    p.add(22).writeU8(0x00);
    p.add(23).writeU8(0x01);
    p.add(24).writeU8(0x00);

    // Bytes 25-26
    p.add(25).writeU8(0x01);
    p.add(26).writeU8(0x1C);

    // Bytes 27-30: Timestamp/counter area
    p.add(27).writeU8(0x00);
    p.add(28).writeU8(0x00);
    p.add(29).writeU8(0x00);
    p.add(30).writeU8(0x01);

    // Byte 31: Data-dependent
    p.add(31).writeU8(0x00);

    // Bytes 32-33: Protocol identifier
    p.add(32).writeU8(0x0B);
    p.add(33).writeU8(0x53);

    // Bytes 34-36: Padding/channel
    p.add(34).writeU8(0x00);
    p.add(35).writeU8(0x00);
    p.add(36).writeU8(0x00);

    // Byte 37: Varies
    p.add(37).writeU8(0x00);

    // Bytes 38: Always 0x00
    p.add(38).writeU8(0x00);

    // Byte 39: Mirror of byte 15 (seq counter)
    p.add(39).writeU8(frame_counter & 0xFF);

    // Byte 40: Mirror of byte 16
    p.add(40).writeU8(0x1A);

    // Bytes 41-42: Padding
    p.add(41).writeU8(0x00);
    p.add(42).writeU8(0x00);

    // Bytes 43-44: Inner header length/timestamp
    p.add(43).writeU8(0x00);
    p.add(44).writeU8(0x00);

    // === Inner DJI Datalink Header (bytes 45-72) ===

    // Bytes 45-46: Service identifier
    p.add(45).writeU8(0x9E);
    p.add(46).writeU8(0x84);

    // Bytes 47-50: Reserved/flags
    p.add(47).writeU8(0xFF);
    p.add(48).writeU8(0xFF);
    p.add(49).writeU8(0xFF);
    p.add(50).writeU8(0xFF);

    // Byte 51: Stream identifier
    p.add(51).writeU8(0x20);

    // Bytes 52-54: Reserved zeros
    p.add(52).writeU8(0x00);
    p.add(53).writeU8(0x00);
    p.add(54).writeU8(0x00);

    // Bytes 55-56: Frame type discriminators (vary by b73)
    // From our analysis, different b73 types have specific byte 55/56 values
    if (b73_type === 0x02) {
        p.add(55).writeU8(0xE1); // Main video frame pattern
        p.add(56).writeU8(0x57);
    } else if (b73_type === 0x06) {
        p.add(55).writeU8(0xC8);
        p.add(56).writeU8(0x57);
    } else if (b73_type === 0x05) {
        p.add(55).writeU8(0xE1);
        p.add(56).writeU8(0x57);
    } else if (b73_type === 0x07) {
        p.add(55).writeU8(0xE1);
        p.add(56).writeU8(0x57);
    } else {
        // Default to main video pattern
        p.add(55).writeU8(0xE1);
        p.add(56).writeU8(0x57);
    }

    // Bytes 57-60: Reserved zeros
    p.add(57).writeU8(0x00);
    p.add(58).writeU8(0x00);
    p.add(59).writeU8(0x00);
    p.add(60).writeU8(0x00);

    // Byte 59: Control flag (should be 0 or 1) - already set above
    // Bytes 61-69: Reserved zeros
    for (var i = 61; i <= 69; i++) {
        p.add(i).writeU8(0x00);
    }

    // Byte 70: NAL marker
    p.add(70).writeU8(0x01);

    // Byte 71: Frame property marker (0x21 most common)
    p.add(71).writeU8(0x21);

    // Byte 72: Frame counter (even values)
    p.add(72).writeU8(frame_counter & 0xFF);

    // === H.264 Payload Area (byte 73+) ===
    // Write a minimal valid H.264 start code + NAL unit
    // Note: The H.264 data actually starts at offset 67 relative to frame,
    // but in our structure byte 73 is where the b73 payload begins.
    // The actual H.264 start code position depends on the inner header structure.

    // From our analysis, H.264 NAL units are at offset 67 from frame start
    // But byte 73 is the b73 type indicator. Let me reconcile this...
    // The H.264 data begins AFTER the inner header, starting around byte 73+.

    // Write a minimal SPS-like NAL unit
    p.add(73).writeU8(0x00);
    p.add(74).writeU8(0x00);
    p.add(75).writeU8(0x01);
    p.add(76).writeU8(0x67); // SPS NAL type

    // Fill rest with some pattern to make it look like valid video data
    for (var i = 77; i < total_size; i++) {
        p.add(i).writeU8((i * 7 + frame_counter) & 0xFF);
    }

    return buf;
}

// ─── AoaServicePort::SendData Hook ──────────────────────────────────────

function hook_send_data() {
    djiModule = Process.getModuleByName("libdjisdk_datalink.so");
    if (!djiModule) {
        console.log("[!] libdjisdk_datalink.so NOT FOUND!");
        console.log("[*] Available modules:");
    Process.enumerateModules().forEach(function(m) {
            if (m.name.indexOf("dji") !== -1 || m.name.indexOf("aoa") !== -1) {
                console.log("    " + m.name + " @ " + m.base);
            }
        });
        return;
    }

    console.log("[*] libdjisdk_datalink.so found at: " + djiModule.base);
    console.log("[*] Searching for AoaServicePort::SendData...");

    var found = false;
    djiModule.enumerateExports().forEach(function(exp) {
        var name = exp.name || "";
        if (name.indexOf("AoaServicePort") !== -1 &&
            name.indexOf("SendData") !== -1 &&
            exp.type === "function") {
            console.log("[*] Found export: " + name + " @" + exp.address);

            Interceptor.attach(exp.address, {
                onEnter: function(args) {
                    var len = args[3].toInt32();
                    var data = args[2];

                    if (len > 0 && len < 50 * 1024) {
                        OUT++;

                        // Try to read datalink_id
                        var dlid = "(?)";
                        try {
                            dlid = args[1].readUtf8String() || "(null)";
                        } catch(e) {}

                        if (len > 500) {
                            VID++;
                            if (VID <= 3 || VID % 20 === 0) {
                                try {
                                    var b72 = data.add(72).readU8();
                                    var b73 = data.add(73).readU8();
                                    console.log("[OUT#" + OUT + "] len=" + len +
                                                " dlid=" + dlid +
                                                " b72=0x" + b72.toString(16) +
                                                " b73=0x" + b73.toString(16));
                                } catch(e) {}
                            }
                        } else {
                            CTL++;
                            if (CTL <= 10 || CTL % 100 === 0) {
                                console.log("[CTL#" + CTL + "] " + dlid + " len=" + len);
                            }
                        }
                    }
                },
                onLeave: function(retval) {}
            });
            found = true;
            console.log("[+] Hooked AoaServicePort::SendData");
        }
    });

    if (!found) {
        console.log("[-] AoaServicePort::SendData not found. Trying alternate hooks...");
        // Try hooking any export with "SendData" in the name
        djiModule.enumerateExports().forEach(function(exp) {
            var name = exp.name || "";
            if (name.indexOf("SendData") !== -1 && exp.type === "function") {
                console.log("[*] Trying alternate: " + name + " @" + exp.address);
                Interceptor.attach(exp.address, {
                    onEnter: function(args) {
                        var len = args[3].toInt32();
                        if (len > 100 && len < 50000) {
                            console.log("[ALTERNATE] " + name + " len=" + len);
                        }
                    },
                    onLeave: function(retval) {}
                });
            }
        });
    }
}

// ─── Frame Injection via direct function call ──────────────────────────

/**
 * Attempt to inject synthetic frames by calling the hooked function directly.
 * We need to figure out the exact C++ signature of AoaServicePort::SendData.
 */
function inject_synthetic_frames(count) {
    console.log("[*] Constructing " + count + " synthetic frames...");

    var b73_types = [0x02, 0x06, 0x05, 0x07]; // Main video types from our analysis

    for (var i = 0; i < count; i++) {
        var b73 = b73_types[i % b73_types.length];
        var frame_ctr = 0xE0 + (i * 2); // Even counter values

        var frame = construct_frame(frame_ctr, b73);

        console.log("[INJ#" + (i+1) + "] b73=0x" + b73.toString(16) +
                    " ctr=0x" + frame_ctr.toString(16) +
                    " magic=" + frame.add(0).readU32().toString(16) +
                    " inner_magic=" + frame.add(45).readU32().toString(16));

        // Display first 80 bytes for verification
        console.log("[INJ#" + (i+1) + "] Header:");
        for (var j = 0; j < 77 && j < 80; j += 16) {
            var hex_parts = [];
            for (var k = 0; k < 16 && (j + k) < 80; k++) {
                var val = frame.add(j + k).readU8();
                hex_parts.push("0123456789abcdef".charAt((val >> 4)) +
                               "0123456789abcdef".charAt(val & 0xF));
            }
            console.log("  [" + j.toString(16).padStart(2, '0') + "] " + hex_parts.join(" "));
        }

        injected_count++;
    }

    console.log("[+] Synthetic frames constructed and logged for verification");
    console.log("[*] To actually inject, we need to call AoaServicePort::SendData");
    console.log("[*] with the constructed frame pointer as an argument.");
}

// ─── RPC Interface ─────────────────────────────────────────────────────

rpc.exports = {
    hookSendData: function() {
        hook_send_data();
        return "Hook installed";
    },

    injectFrames: function(count) {
        count = count || 5;
        inject_synthetic_frames(count);
        return "Constructed " + count + " frames (see logs above)";
    },

    getStatus: function() {
        return JSON.stringify({
            out: OUT,
            video: VID,
            control: CTL,
            injected: injected_count
        });
    },

    dumpHeader: function() {
        // Construct a sample frame and dump its full header
        var frame = construct_frame(0xE0, 0x02);
        var lines = [];
        lines.push("=== Synthetic Frame Header (b73=0x02, ctr=0xe0) ===");
        for (var i = 0; i < 73; i++) {
            var val = frame.add(i).readU8();
            lines.push("  byte[" + i.toString().padStart(2, '0') + "] = 0x" +
                       val.toString(16).padStart(2, '0'));
        }
        return lines.join("\n");
    }
};

// ─── Initialization ────────────────────────────────────────────────────

console.log("[*] DJI Frame Injection Script Loaded");
console.log("[*] Available RPC commands:");
console.log("    hookSendData()     — Hook AoaServicePort::SendData");
console.log("    injectFrames(n)    — Construct n synthetic frames");
console.log("    getStatus()        — Get frame counters");
console.log("    dumpHeader()       — Dump constructed header byte-by-byte");

// Auto-hook on load
setTimeout(function() {
    hook_send_data();
}, 1000);

setInterval(function() {
    console.log("[STATS] OUT=" + OUT + " VID=" + VID + " CTL=" + CTL + " INJ=" + injected_count);
}, 15000);
