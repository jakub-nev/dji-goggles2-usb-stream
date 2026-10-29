// analyze-senda.js — Analyze captured SendData frames in real-time
// Run alongside hook script or as analysis of live data

var MOD = Process.getModuleByName("libdjisdk_datalink.so");
if (!MOD) { print("Module not found!"); process.exit(1); }

var SEND_ADDR = MOD.base.add(0x6b8cf);
var IMPL_ADDR = MOD.base.add(0x6b8d5);

console.log("[*] Analyzing SendData traffic...");

var FRAME_TYPES = {};
var SIZE_DIST = {};
var TOTAL = 0;
var FRAMES_FOUND = 0;

Interceptor.attach(SEND_ADDR, {
    onEnter: function(args) {
        TOTAL++;
        var dataPtr = this.context.r2;
        var length  = this.context.r3.toUInt32();

        // Track size distribution
        var sizeKey = Math.floor(length / 100) * 100;
        SIZE_DIST[sizeKey] = (SIZE_DIST[sizeKey] || 0) + 1;

        if (length > 72 && !dataPtr.isNull()) {
            // b73 type at bytes 55-56
            var b73_lo = dataPtr.add(55).readU8();
            var b73_hi = dataPtr.add(56).readU8();
            var b73_type = (b73_hi << 8) | b73_lo;

            // Frame counter at byte 72
            var fc = dataPtr.add(72).readU8();

            // First byte check
            var first = dataPtr.readU8();

            if (first === 0x55 && length > 72) {
                FRAMES_FOUND++;

                var typeKey = "0x" + b73_type.toString(16);
                if (!FRAME_TYPES[typeKey]) {
                    FRAME_TYPES[typeKey] = { count: 0, totalSize: 0, exampleLen: length };
                }
                FRAME_TYPES[typeKey].count++;
                FRAME_TYPES[typeKey].totalSize += length;

                if (b73_type === 0x02 || b73_type === 0x05 || b73_type === 0x06 || b73_type === 0x07) {
                    // Log detailed info for known video types
                    console.log("FRAME #" + FRAMES_FOUND + " type=0x" + typeKey + " len=" + length + " fc=0x" + fc.toString(16));
                }
            }
        }
    },
    onLeave: function() {}
});

Interceptor.attach(IMPL_ADDR, {
    onEnter: function() {},
    onLeave: function() {}
});

// After 5 seconds, print summary and keep capturing
setTimeout(function() {
    console.log("\n=== SUMMARY ===");
    console.log("Total SendData calls: " + TOTAL);
    console.log("Frame-like packets (0x55, len>72): " + FRAMES_FOUND);

    console.log("\nFrame type distribution:");
    var sortedTypes = Object.keys(FRAME_TYPES).sort(function(a, b) {
        return FRAME_TYPES[b].count - FRAME_TYPES[a].count;
    });
    for (var i = 0; i < sortedTypes.length; i++) {
        var t = sortedTypes[i];
        var info = FRAME_TYPES[t];
        console.log("  " + t + ": " + info.count + " frames, avg size=" + Math.round(info.totalSize / info.count));
    }

    console.log("\nSize distribution (bucketed):");
    var sortedSizes = Object.keys(SIZE_DIST).sort(function(a, b) {
        return SIZE_DIST[b] - SIZE_DIST[a];
    });
    for (var j = 0; j < sortedSizes.length && j < 15; j++) {
        console.log("  " + sortedSizes[j] + "-" + (parseInt(sortedSizes[j]) + 100) + ": " + SIZE_DIST[sortedSizes[j]]);
    }

    // Now also set up the capture hook for detailed analysis
    console.log("\n=== Detailed Capture Mode ===");
}, 8000);

console.log("[+] Analysis running... (press Ctrl+C to stop)");
