// diagnose-datalink.js — Comprehensive diagnostics for libdjisdk_datalink.so
// Run: frida -H localhost:27042 --token TOKEN -p PID -l diagnose-datalink.js

var MODULE_NAME = "libdjisdk_datalink.so";

console.log("[*] DJI Datalink Diagnostics Script");
console.log("[*] Platform:", Process.platform);
console.log("[*] Arch:", Process.arch);

// 1. Find the module
var module = Process.getModuleByName(MODULE_NAME);
if (!module) {
    console.log("  [-] " + MODULE_NAME + " NOT FOUND");
    console.log("  [*] Available modules:");
    Process.enumerateModules().forEach(function(m) {
        if (m.name.indexOf("dji") !== -1 || m.name.indexOf("ajet") !== -1 ||
            m.name.indexOf("datalink") !== -1 || m.name.indexOf("usb") !== -1 ||
            m.name.indexOf("aoa") !== -1) {
            console.log("    " + m.name + " @ " + m.base + " (" + m.size + " bytes)");
        }
    });
} else {
    console.log("  [+] Found at: " + module.base);
    console.log("  [+] Size: " + module.size + " bytes");

    // 2. Enumerate ALL exports containing key strings
    var KEYWORDS = ["Aoa", "aoa", "SendData", "send", "USB", "usb", "Frame", "frame",
                     "Port", "port", "Service", "service", "Transfer", "transfer"];

    console.log("\n[*] Searching exports for keywords: " + KEYWORDS.join(", "));
    var foundExports = 0;
    module.enumerateExports().forEach(function(exp) {
        var name = exp.name || "";
        for (var i = 0; i < KEYWORDS.length; i++) {
            if (name.indexOf(KEYWORDS[i]) !== -1) {
                console.log("  [" + exp.type + "] " + name + " @" + exp.address);
                foundExports++;
                break;
            }
        }
    });
    console.log("[*] Found " + foundExports + " matching exports");

    // 3. Also search symbol table for mangled C++ names
    console.log("\n[*] Searching dynamic symbols for Aoa/SendData patterns...");
    try {
        var debugSymbols = DebugSymbol.fromAddress(module.base);
        console.log("  Symbol: " + debugSymbols.name);
    } catch(e) {
        console.log("  Note: " + e);
    }

    // 4. Try to find AoaServicePort via pattern scanning in the binary
    console.log("\n[*] Looking for AoaServicePort class methods...");

    // Read common string patterns from the module
    var SEARCH_STRINGS = ["AoaServicePort", "SendData", "AoaService", "UsbTransfer"];
    for (var s = 0; s < SEARCH_STRINGS.length; s++) {
        var target = SEARCH_STRINGS[s];
        var matches = Memory.scanSync(module.base, module.size, {
            pattern: target.split('').map(function(c) { return c.charCodeAt(0).toString(16).padStart(2,'0'); }).join('')
        });
        if (matches.length > 0) {
            console.log("  String \"" + target + "\" found at " + matches[0].address);
        }
    }

    // 5. Try to hook AoaServicePort::SendData by scanning for the symbol
    console.log("\n[*] Attempting to locate SendData by pattern scan...");

    // Scan for common SendData mangled names
    var CPLUS_PLUS_PATTERNS = [
        "_ZN14AoaServicePort9SendDataEPv",  // _Z14AoaServicePort9SendDataPv (possibly)
        "AoaServicePort::SendData",
    ];
}

// 6. Try to find and hook SendData via all known entry points
console.log("\n[*] Scanning for SendData across ALL modules...");
Process.enumerateModules().forEach(function(mod) {
    try {
        mod.enumerateExports().forEach(function(exp) {
            var name = exp.name || "";
            if (name.indexOf("SendData") !== -1 && name.indexOf("Aoa") !== -1) {
                console.log("  [" + mod.name + "] " + name + " @" + exp.address);
            }
        });
    } catch(e) {}
});

// 7. Auto-scan for AoaServicePort::SendData by trying common mangled names
console.log("\n[*] Trying to resolve AoaServicePort::SendData via dlsym-style lookup...");

var POSSIBLE_SYMBOLS = [
    "_ZN14AoaServicePort9SendDataEPS_",
    "_ZN14AoaServicePort9SendDataEPv",
    "_Z14SendData14AoaServicePortPv",
    "AoaServicePort::SendData",
    "AoaServicePort::send_data",
    "_ZNK14AoaServicePort9SendDataEPv",
];

for (var i = 0; i < POSSIBLE_SYMBOLS.length; i++) {
    var sym = POSSIBLE_SYMBOLS[i];
    try {
        var addr = DebugSymbol.fromName(sym);
        console.log("  [+] Resolved '" + sym + "' @ " + addr);
    } catch(e) {
        // silent - most won't resolve
    }
}

// 8. Print memory layout info
console.log("\n[*] Current process memory map (relevant segments):");
Memory.enumerateRanges({ coalesce: true }).forEach(function(rng) {
    var protection = rng.protection || "";
    if (protection.indexOf("r") !== -1 && protection.indexOf("x") !== -1) {
        var range_module = rng.base;
        try {
            var mod = Process.getModuleBaseAddress(0); // will fail, but let's check
        } catch(e) {}
    }
});

// Print DJI-related modules info
console.log("\n[*] All DJI/AJET modules:");
Process.enumerateModules().forEach(function(m) {
    if (m.name.indexOf("dji") !== -1 || m.name.indexOf("ajet") !== -1 ||
        m.name.indexOf("datalink") !== -1) {
        console.log("  " + m.name + " @ " + m.base + " size=" + m.size);
    }
});

console.log("\n[*] Diagnostics complete.");
console.log("[*] Script is ready for hook installation commands via REPL.");
