// hook-compact.js — Compact one-line-per-frame output for easy parsing
var MOD = Process.getModuleByName("libdjisdk_datalink.so");
if (!MOD) { print("Module not found!"); process.exit(1); }

var SEND_ADDR = MOD.base.add(0x6b8cf);
var IMPL_ADDR = MOD.base.add(0x6b8d5);
console.log("[*] Compact capture (cap 500)...");

var COUNT = 0;
var FRAMES = 0;
var MAX_FRAMES = 500;

Interceptor.attach(SEND_ADDR, {
    onEnter: function(args) {
        if (FRAMES >= MAX_FRAMES) return;

        var dataPtr = this.context.r2;
        var length  = this.context.r3.toUInt32();

        if (length > 72 && !dataPtr.isNull()) {
            var first = dataPtr.readU8();
            if (first === 0x55) {
                FRAMES++;

                // All key fields compactly
                var b73_55 = dataPtr.add(55).readU8().toString(16).padStart(2,'0');
                var b73_56 = dataPtr.add(56).readU8().toString(16).padStart(2,'0');
                var b73_le = (dataPtr.add(55).readU8() | (dataPtr.add(56).readU8() << 8)).toString(16);
                var b73_be = ((dataPtr.add(55).readU8() << 8) | dataPtr.add(56).readU8()).toString(16);

                var fc = dataPtr.add(72).readU8().toString(16);
                var inner_sz = dataPtr.add(45).readU16();
                var dl = (dataPtr.add(48).readU8() | (dataPtr.add(49).readU8() << 8));
                var sz_f = dataPtr.add(4).readU32();

                // Byte 0-3 as hex string for magic detection
                var magic_bytes = [
                    dataPtr.readU8().toString(16).padStart(2,'0'),
                    dataPtr.add(1).readU8().toString(16).padStart(2,'0'),
                    dataPtr.add(2).readU8().toString(16).padStart(2,'0'),
                    dataPtr.add(3).readU8().toString(16).padStart(2,'0')
                ].join('');

                // First 10 bytes hex for pattern detection
                var first10 = [];
                for (var i = 0; i < 10 && i < length; i++) {
                    first10.push(dataPtr.add(i).readU8().toString(16).padStart(2,'0'));
                }

                console.log("FRAME len=" + length + " magic=" + magic_bytes +
                    " b73_le=0x" + b73_le + " b73_be=0x" + b73_be +
                    " dl=0x" + dl.toString(16) + " fc=0x" + fc +
                    " inner=" + inner_sz + " szf=" + sz_f +
                    " |" + first10.join('') + "|");
            }
        }
    },
    onLeave: function() {}
});

Interceptor.attach(IMPL_ADDR, {
    onEnter: function() {},
    onLeave: function() {}
});

console.log("[+] Hooks installed.");
