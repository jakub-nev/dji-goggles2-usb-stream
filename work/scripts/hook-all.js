// hook-all.js — Capture EVERY SendData call (including small control packets)
var MOD = Process.getModuleByName("libdjisdk_datalink.so");
if (!MOD) { print("Module not found!"); process.exit(1); }

var SEND_ADDR = MOD.base.add(0x6b8cf);
var IMPL_ADDR = MOD.base.add(0x6b8d5);
console.log("[*] Capturing ALL SendData calls...");

var TOTAL = 0;
var FRAMES = 0;
var SMALL = 0;
var MAX = 1000;

Interceptor.attach(SEND_ADDR, {
    onEnter: function(args) {
        if (TOTAL >= MAX) return;
        TOTAL++;

        var dataPtr = this.context.r2;
        var length  = this.context.r3.toUInt32();

        if (!dataPtr.isNull() && length > 0 && length < 65536) {
            // Read first byte and magic bytes
            var first = dataPtr.readU8();
            var four_bytes = "";
            for (var i = 0; i < 4 && i < length; i++) {
                four_bytes += dataPtr.add(i).readU8().toString(16).padStart(2,'0');
            }

            if (length > 72 && first === 0x55) {
                FRAMES++;

                // b73 both endiannesses, datalink, frame counter
                var b73_le = (dataPtr.add(55).readU8() | (dataPtr.add(56).readU8() << 8)).toString(16);
                var b73_be = ((dataPtr.add(55).readU8() << 8) | dataPtr.add(56).readU8()).toString(16);
                var fc = dataPtr.add(72).readU8().toString(16);
                var dl = (dataPtr.add(48).readU8() | (dataPtr.add(49).readU8() << 8));

                console.log("FRAME len=" + length + " magic=" + four_bytes +
                    " b73=0x" + b73_le + "/" + b73_be +
                    " dl=0x" + dl.toString(16) +
                    " fc=0x" + fc);
            } else if (length <= 32) {
                // Small packet - show what it is
                var short_hex = "";
                var show = Math.min(length, 20);
                for (var j = 0; j < show; j++) {
                    short_hex += dataPtr.add(j).readU8().toString(16).padStart(2,'0') + " ";
                }
                console.log("SMALL len=" + length + " first=0x" + first.toString(16) + " |" + short_hex.trim() + "|");
            } else {
                // Medium/large non-frame (shouldn't happen often)
                console.log("OTHER len=" + length + " first=0x" + first.toString(16) + " magic=" + four_bytes);
            }
        }
    },
    onLeave: function() {}
});

Interceptor.attach(IMPL_ADDR, {
    onEnter: function() {},
    onLeave: function() {}
});

// Print summary at the end
setTimeout(function() {
    console.log("\n=== SUMMARY ===");
    console.log("Total SendData calls: " + TOTAL);
    console.log("  Frame packets (0x55, len>72): " + FRAMES);
    console.log("  Small control packets (<=32B): " + SMALL);
    console.log("  Other/missing from counts: " + (TOTAL - FRAMES - SMALL));
}, 15000);
