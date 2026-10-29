// hook-senda.js — Hook AoaServicePort::SendData to capture frames
// Addresses from enumerateExports() on libdjisdk_datalink.so
// Run: frida -H localhost:27042 --token TOKEN -p PID -l hook-senda.js

console.log("[*] DJI SendData Capture Script");

var MOD = Process.getModuleByName("libdjisdk_datalink.so");
if (!MOD) { print("Module not found!"); process.exit(1); }

// Exact addresses from enumerateExports() on THIS device/build
var SEND_ADDR   = MOD.base.add(0x6b8cf);  // AoaServicePort::SendData @ 0xbac828cf
var IMPL_ADDR   = MOD.base.add(0x6b8d5);  // AoaServicePort::Impl::SendData @ 0xbac828d5

console.log("[+] Module: " + MOD.name + " @" + MOD.base);
console.log("[+] Hooking AoaServicePort::SendData @" + SEND_ADDR);
console.log("[+] Hooking AoaServicePort::Impl::SendData @" + IMPL_ADDR);

var COUNT = 0;
var MAX_CAPTURES = 200;
var HEX_LIMIT = 180; // hex dump first N bytes

Interceptor.attach(SEND_ADDR, {
    onEnter: function(args) {
        if (COUNT >= MAX_CAPTURES) return;

        // ARM AAPCS calling convention for C++ method:
        // r0 = this pointer
        // r1 = const std::string& (portId / servicePortType)
        // r2 = unsigned char* data buffer pointer
        // r3 = unsigned int length

        var thisPtr = this.context.r0;
        var dataPtr = this.context.r2;
        var length  = this.context.r3.toUInt32();

        console.log("\n[#] SendData #" + COUNT++);
        console.log("  this=0x" + thisPtr.toString(16) + " data=0x" + dataPtr.toString(16) + " len=" + length);

        if (length > 0 && length < 65536 && !dataPtr.isNull()) {
            // Hex dump first bytes
            var hexParts = [];
            var show = Math.min(length, HEX_LIMIT);
            for (var i = 0; i < show; i++) {
                hexParts.push(dataPtr.add(i).readU8().toString(16).padStart(2, '0'));
            }
            console.log("  payload: " + hexParts.join(' '));

            // Detect frame-like packets (start with 0x55)
            var first = dataPtr.readU8();
            if (first === 0x55 && length > 72) {
                console.log("  >>> FRAME PACKET detected!");

                // DUML outer header analysis
                console.log("  --- DUML Header ---");
                console.log("  len=" + length);

                // Bytes 4-7: size field
                var sizeField = dataPtr.add(4).readU32();
                console.log("  size@4=0x" + sizeField.toString(16) + " (" + sizeField + ")");

                // Byte 8-9: du_protocol_version
                var protoVerHi = dataPtr.add(8).readU8();
                var protoVerLo = dataPtr.add(9).readU8();
                console.log("  protocol_ver@" + [8,9].join(',') + " = 0x" +
                    protoVerHi.toString(16) + protoVerLo.toString(16));

                // Bytes 24-25: inner_header_size
                var innerSz = dataPtr.add(24).readU16();
                console.log("  inner_header_size@" + [24,25].join(',') + " = " + innerSz);

                // Bytes 48-49: datalink_id candidates
                var di0 = dataPtr.add(48).readU8();
                var di1 = dataPtr.add(49).readU8();
                console.log("  datalink@" + [48,49].join(',') + " = 0x" +
                    (di1<<8|di0).toString(16));

                // b73 type at bytes 55-56
                var b73_55 = dataPtr.add(55).readU8();
                var b73_56 = dataPtr.add(56).readU8();
                console.log("  b73@" + [55,56].join(',') + " = 0x" +
                    (b73_56<<8|b73_55).toString(16));

                // Inner header size field
                var innerSizeField = dataPtr.add(45).readU16();
                console.log("  inner_size@" + [45,46].join(',') + " = 0x" + innerSizeField.toString(16));

                // Byte 72: frame counter
                var frameCounter = dataPtr.add(72).readU8();
                console.log("  frame_counter@72 = 0x" + frameCounter.toString(16));

                // NAL marker at offset 67-70
                if (length > 71) {
                    var nal = dataPtr.add(67).readU32();
                    console.log("  NAL_candidate@" + [67,70].join(',') + " = 0x" + nal.toString(16));

                    // Check if raw H.264 (0x000001 or 0x00000001)
                    var startCode = dataPtr.add(67).readU32();
                    if (startCode === 0x00000100 || startCode === 0x00000001 ||
                        startCode === 0x01000000 || startCode === 0x00010000) {
                        console.log("  >>> RAW H.264 NAL START CODE at offset 67!");
                    }

                    // Check for direct NAL type byte (0x00-0x31 range for valid NAL types)
                    var nalByte = dataPtr.add(67).readU8();
                    if (nalByte <= 0x31 && nalByte >= 0x01) {
                        console.log("  >>> H.264 NAL type=" + nalByte + " at offset 67!");
                    }
                }

                // Magic at bytes 13-16 (on some frame types)
                if (length > 16) {
                    var magic = dataPtr.add(13).readU32();
                    console.log("  magic@" + [13,16].join(',') + " = 0x" + magic.toString(16));
                }

                // Video magic constant check
                if (magic === 0x55CC4A57) {
                    console.log("  >>> VIDEO MAGIC CONSTANT MATCH!");
                }
            } else if (first !== 0x55) {
                console.log("  non-frame (first=0x" + first.toString(16) + ")");
            }
        }
    },
    onLeave: function(retval) {
        // Don't modify return - just observe
    }
});

// Also hook the Impl variant
Interceptor.attach(IMPL_ADDR, {
    onEnter: function(args) {
        console.log("  [IMPL::SendData] called");
        // Dump same info for impl variants
        var dataPtr = this.context.r2;
        var length = this.context.r3.toUInt32();
        console.log("  data=0x" + dataPtr.toString(16) + " len=" + length);
    },
    onLeave: function() {}
});

console.log("[+] Hooks installed. Capturing up to " + MAX_CAPTURES + " frames.");
console.log("[+] AoaServicePort methods: Initialize, Start, SendData, Stop, Uninitialize all visible");
console.log("[+] Try calling the DJI app — plug in goggles/dongle to trigger USB events.");
