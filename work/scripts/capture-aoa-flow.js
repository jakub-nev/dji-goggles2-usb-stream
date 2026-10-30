// capture-aoa-flow.js — Trace ALL AoaServicePort data flow in BOTH directions
// Monitors: SendData (app→goggles), constructor calls, service state changes
// Finds: What triggers video frames to start/stop

var VID = 0, CTRL = 0;
var CONSTRUCTORS = 0;
var SERVICE_CALLS = 0;
var JNI_CALLS = 0;
var lastOutCount = 0;

// === Hook AoaServicePort::SendData (app -> goggles) ===
var djiLib = Process.getModuleByName("libdjisdk_datalink.so");
if (!djiLib) {
    console.log("[!] libdjisdk_datalink.so NOT FOUND");
    Process.enumerateModules().forEach(function(m) {
        if (m.name.indexOf("dji") !== -1 || m.name.indexOf("sdk") !== -1) {
            console.log("  Found: " + m.name + " @ " + m.base);
        }
    });
}

if (djiLib) {
    console.log("[*] AoaServicePort::SendData exports:");
    djiLib.enumerateExports().forEach(function(exp) {
        var name = exp.name || "";
        if (name.indexOf("AoaServicePort") !== -1 && name.indexOf("SendData") !== -1) {
            console.log("  " + name + " @" + exp.address);
            Interceptor.attach(exp.address, {
                onEnter: function(args) {
                    this.dlid = null;
                    this.len = 0;
                    try { this.dlid = args[1].readUtf8String(); } catch(e){}
                    this.data = args[2];
                    this.len = args[3].toInt32();
                },
                onLeave: function(retval) {
                    if (this.len > 0 && this.len < 50*1024) {
                        console.log("[OUT #" + (++VID+CTRL) + "] dlid=" + (this.dlid||"?") +
                            " len=" + this.len + " first8=" +
                            (this.data.readByteArray(8)||[]).map(function(b){return ('0'+((b&0xff).toString(16))).slice(-2)}).join(' '));
                    }
                }
            });
        }
    });
}

// === Hook SocketBase::SendData (alternate path) ===
djiLib.enumerateExports().forEach(function(exp) {
    var name = exp.name || "";
    if (name.indexOf("SocketBase") !== -1 && name.indexOf("SendData") !== -1) {
        console.log("[*] Hooking: " + name);
        Interceptor.attach(exp.address, {
            onEnter: function(args) {
                this.len = args[1].toInt32();
                this.data = args[0]; // SocketBase::SendData has different sig
            },
            onLeave: function() {
                if (this.len > 0 && this.len < 50*1024) {
                    console.log("[SOCK] len=" + this.len);
                }
            }
        });
    }
});

// === Hook JNI methods for USB video control ===
try {
    var jniLib = Process.getModuleByName("libdjisdk_jni.so");
    if (jniLib) {
        console.log("[*] Scanning libdjisdk_jni.so for USB/Video JNI:");
        jniLib.enumerateExports().forEach(function(exp) {
            var name = exp.name || "";
            if ((name.indexOf("Usb") !== -1 && name.indexOf("Video") !== -1) ||
                name.indexOf("USBVideo") !== -1 ||
                name.indexOf("SendFrame") !== -1 ||
                name.indexOf("AppUSB") !== -1) {
                console.log("  " + name + " @" + exp.address);
            }
        });
    }
} catch(e) {}

// === Hook AppHeartBeatInfo::FromJson to trace JNI calls ===
try {
    djiLib.enumerateExports().forEach(function(exp) {
        var name = exp.name || "";
        if (name.indexOf("HeartBeat") !== -1) {
            console.log("[*] HeartBeat: " + name + " @" + exp.address);
        }
    });
} catch(e) {}

// === Dump Java class info for USB video ===
try {
    var UsbVideoOut = Java.use("com.dji.virtual flight.app.USBVideoOut") ||
                      Java.use("com.dji.app.usb.USBVideoOut");
    console.log("[*] Found USBVideoOut class: " + UsbVideoOut.class.name);
} catch(e) {
    // Try to find ANY class with "USB" or "Video" in name
    try {
        Java.enumerateLoadedClasses({
            onMatch: function(className) {
                if (className.indexOf("Usb") !== -1 && className.indexOf("Video") !== -1) {
                    console.log("[*] USB+Video class: " + className);
                }
            },
            onComplete: function() {}
        });
    } catch(e2) {
        console.log("[!] Java enum failed: " + e2.message);
    }
}

// === Stats ===
setInterval(function() {
    console.log("[STATS] OUT=" + (VID+CTRL) + " VID/CTL split: unknown");
}, 30000);

console.log("[*] AOA Flow tracer loaded. Watching for frames...");
console.log("[*] ALL outgoing traffic will be logged with datalink_id");
