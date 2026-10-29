// simple-inject.js — Minimal test script for DJI Frida gadget
// Tests basic connection and frame construction without process attachment

console.log("[*] Simple injection script loaded");
console.log("[*] Platform:", Process.platform);
console.log("[*] Arch:", Process.arch);
console.log("[*] Module base for libdjisdk_datalink.so:");

try {
    var module = Process.getModuleByName("libdjisdk_datalink.so");
    if (module) {
        console.log("  [+] Found at: " + module.base);
        console.log("  [+] Size: " + module.size + " bytes");

        // Look for AoaServicePort exports
        console.log("[*] Enumerating exports with 'Aoa' or 'SendData':");
        var found = 0;
        module.enumerateExports().forEach(function(exp) {
            var name = exp.name || "";
            if (name.indexOf("Aoa") !== -1 || name.indexOf("SendData") !== -1) {
                console.log("  [" + exp.type + "] " + name + " @" + exp.address);
                found++;
            }
        });
        console.log("[*] Found " + found + " matching exports");
    } else {
        console.log("  [-] libdjisdk_datalink.so NOT FOUND");
    }
} catch(e) {
    console.log("  [-] Error: " + e);
}

// Test frame construction in JavaScript
function test_frame() {
    console.log("\n[*] Testing frame construction...");
    var size = 100;
    var buf = Memory.alloc(size);

    // Write magic bytes
    buf.add(0).writeU32(0x574A4CC55); // Note: byte order might be different
    buf.add(4).writeU16(100);
    buf.add(45).writeU8(0x9E);
    buf.add(72).writeU8(0xE0);

    console.log("  Magic at 0: 0x" + buf.add(0).readU32().toString(16));
    console.log("  Size at 4: " + buf.add(4).readU16());
    console.log("  Byte 45: 0x" + buf.add(45).readU8().toString(16));
    console.log("  Byte 72: 0x" + buf.add(72).readU8().toString(16));

    // Verify magic (correct byte order)
    var expected_magic = 0x55; // First byte should be 0x55
    var actual = buf.add(0).readU8();
    console.log("  First byte: 0x" + actual.toString(16) + " (expected 0x55)");

    return "Frame test complete";
}

// RPC exports for testing
rpc.exports = {
    testFrame: function() {
        return test_frame();
    },
    getModules: function() {
        var dji_modules = [];
        Process.enumerateModules().forEach(function(m) {
            if (m.name.indexOf("dji") !== -1 || m.name.indexOf("ajet") !== -1 ||
                m.name.indexOf("UE4") !== -1 || m.name.indexOf("Unity") !== -1) {
                dji_modules.push(m.name + " @ " + m.base.toString());
            }
        });
        return JSON.stringify(dji_modules);
    },
    hookSendData: function() {
        return "Hook install requested";
    }
};

console.log("[*] Script ready. RPC exports: testFrame, getModules, hookSendData");

// Auto-test on load
setTimeout(function() {
    console.log("\n[*] Running auto-test...");
    test_frame();

    // Show available modules
    console.log("\n[*] DJI-related modules:");
    Process.enumerateModules().forEach(function(m) {
        if (m.name.indexOf("dji") !== -1 || m.name.indexOf("ajet") !== -1) {
            console.log("  " + m.name + " @ " + m.base + " (" + m.size + " bytes)");
        }
    });
}, 500);
