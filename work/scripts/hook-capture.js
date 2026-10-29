// hook-capture.js — Extended frame capture with both byte-order interpretations
var MOD = Process.getModuleByName("libdjisdk_datalink.so");
if (!MOD) { print("Module not found!"); process.exit(1); }

var SEND_ADDR = MOD.base.add(0x6b8cf);
var IMPL_ADDR = MOD.base.add(0x6b8d5);

console.log("[*] Extended frame capture (up to 500 frames)...");

var COUNT = 0;
var FRAMES = 0;
var MAX_FRAMES = 500;
var output_lines = [];

function addLog(s) {
    output_lines.push(s);
    console.log(s);
}

Interceptor.attach(SEND_ADDR, {
    onEnter: function(args) {
        if (FRAMES >= MAX_FRAMES) return;

        var dataPtr = this.context.r2;
        var length  = this.context.r3.toUInt32();

        if (length > 72 && !dataPtr.isNull()) {
            var first = dataPtr.readU8();
            if (first === 0x55) {
                FRAMES++;

                // b73 bytes 55-56 — try BOTH endiannesses
                var b73_le = dataPtr.add(55).readU8() | (dataPtr.add(56).readU8() << 8);
                var b73_be = (dataPtr.add(55).readU8() << 8) | dataPtr.add(56).readU8();

                // Frame counter at byte 72
                var fc = dataPtr.add(72).readU8();

                // Inner header fields
                var inner_sz = dataPtr.add(45).readU16();
                var dl0 = dataPtr.add(48).readU8();
                var dl1 = dataPtr.add(49).readU8();
                var datalink = dl0 | (dl1 << 8);

                // Size field at bytes 4-7
                var size_field = dataPtr.add(4).readU32();

                // Check video magic at offset 0 (first 4 bytes could BE the magic)
                var first_four = dataPtr.add(1).readU32(); // bytes 1-4
                var has_magic = (first_four === 0x574ACC55 || dataPtr.add(1).readU16() === 0xCC55);

                addLog("F#" + FRAMES + " len=" + length +
                    " b73_le=0x" + b73_le.toString(16) +
                    " b73_be=0x" + b73_be.toString(16) +
                    " dl=0x" + datalink.toString(16) +
                    " fc=0x" + fc.toString(16) +
                    " inner_sz=" + inner_sz +
                    " size_f=" + size_field +
                    (has_magic ? " MAGIC!" : ""));

                // Track per frame type in both interpretations
                rpc.update(b73_le.toString(16), length, b73_be.toString(16));
            }
        }
    },
    onLeave: function() {}
});

// RPC for collecting stats
rpc.exports = {
    update: function(typeA, lenA, typeB) {
        // Collect at runtime
    }
};

Interceptor.attach(IMPL_ADDR, {
    onEnter: function() {},
    onLeave: function() {}
});

// Summary after 10 seconds
setTimeout(function() {
    addLog("\n=== CAPTURE SUMMARY ===");
    addLog("Total SendData calls with len>72 and first=0x55: " + FRAMES);
    addLog("\nCapture complete. Output saved to output_lines array.");

    // Print all captured frames compactly
    addLog("\n=== ALL FRAMES ===");
    for (var i = 0; i < output_lines.length; i++) {
        if (output_lines[i].startsWith('F#')) {
            addLog(output_lines[i]);
        }
    }
}, 12000);
