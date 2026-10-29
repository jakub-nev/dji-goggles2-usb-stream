// check-exports.js — Check how exports appear vs what findExportByName expects
console.log("[*] Checking export name formats...");

var MODULE = "libdjisdk_datalink.so";
var mod = Process.getModuleByName(MODULE);
if (!mod) { print("Module not found"); process.exit(1); }

// Method 1: enumerateExports and look for SendData
console.log("\n[*] From enumerateExports():");
var sendaExports = [];
mod.enumerateExports().forEach(function(exp) {
    var name = exp.name || "";
    if (name.indexOf("SendData") !== -1 && name.indexOf("Aoa") !== -1) {
        console.log("  export: " + name + " @" + exp.address);
        sendaExports.push(name);
    }
});

// Method 2: Try findExportByName with each found name
console.log("\n[*] Testing Module.findExportByName():");
for (var i = 0; i < sendaExports.length; i++) {
    var found = Module.findExportByName(MODULE, sendaExports[i]);
    console.log("  findExportByName('" + sendaExports[i].substring(0, 40) + "...') -> " + (found || "NULL"));
}

// Method 3: Also try without the long template suffix
console.log("\n[*] Trying abbreviated names:");
var SHORT_NAMES = [
    "AoaServicePort::SendData",
    "_ZN3dji4core14AoaServicePort8SendDataERKNSt6__ndk112basic_stringIcNS2_11char_traitsIcEENS2_9allocatorIcEEEEPhj",
];

for (var j = 0; j < SHORT_NAMES.length; j++) {
    var shortFound = Module.findExportByName(MODULE, SHORT_NAMES[j]);
    console.log("  findExportByName('" + SHORT_NAMES[j].substring(0, 50) + "...') -> " + (shortFound || "NULL"));
}

// Method 4: Scan all exports for the shortest SendData-related name
console.log("\n[*] All unique-export-ish SendData names (first 200 chars):");
var seen = {};
mod.enumerateExports().forEach(function(exp) {
    var name = exp.name || "";
    if (name.indexOf("SendData") !== -1 && !seen[name]) {
        seen[name] = true;
        console.log("  \"" + name.substring(0, 200) + "\" @" + exp.address);
    }
});

// Method 5: Check what DebugSymbol.fromName gives us
console.log("\n[*] Testing DebugSymbol.fromName():");
try {
    var sym = DebugSymbol.fromAddress(mod.base.add(0x6b8cf));
    console.log("  fromAddress(0x" + (mod.base.add(0x6b8cf)).toString(16) + ") -> " + sym.name);
} catch(e) {
    console.log("  Error: " + e);
}

console.log("\n[*] Done.");
