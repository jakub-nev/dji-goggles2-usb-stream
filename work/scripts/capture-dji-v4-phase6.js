// Phase 6: Capture DJI encoder pipeline — raw H.264 vs transformed data
// Hooks SendFrameToRc (final transform output), AndroidCoder (raw encode output),
// and traces DJICoderRunner::Run() (main encoding loop)

var rcCount = 0;
var coderCount = 0;
var androidCount = 0;
var videoCount = 0;
var maxFrames = 30; // limit to avoid flooding

function hexDump(ptr, len, label) {
    if (len <= 0 || len > 65536) return label + " invalid len=" + len;
    var n = Math.min(len, 128); // show first 128 bytes
    var parts = [];
    for (var i = 0; i < n; i++) {
        var byteVal = ptr.add(i).readU8(0);
        var h = byteVal % 256;
        var hi = "0123456789abcdef".charAt((h >> 4));
        var lo = "0123456789abcdef".charAt(h & 0xF);
        parts.push(hi + lo);
    }
    var hex = parts.join(" ");
    return label + (len > n ? (" " + len + " bytes, showing first " + n) : "") + "\n  " + hex;
}

// ============================================================
// Hook 1: FDjiRcTransferFrame::SendFrameToRc — THE FINAL SEND
// Signature: SendFrameToRc(void* data, uint16_t size, void(*callback)(void*, unsigned int))
// Address: 0xbcc2b300 (confirmed via export search)
// This is where transformed frames go to the goggles.
// ============================================================
var sendFrameAddr = Process.getModuleByName("libUE4.so").findExportByName("_ZN19FDjiRcTransferFrame13SendFrameToRcEPhjPFvS0_jE");
console.log("[P6] FDjiRcTransferFrame::SendFrameToRc -> " + sendFrameAddr);

Interceptor.attach(sendFrameAddr, {
    onEnter: function(args) {
        var dataPtr = args[1];   // void* — the frame data (TRANSFORMED)
        var dataSize = parseInt(args[2]);      // uint16_t size (already a number in this Frida build)

        rcCount++;

        // Check if this looks like a DUML video frame
        try {
            var b0 = dataPtr.readU8(0);
            var b1 = dataPtr.add(1).readU8(0);
            var isDuml = (b0 === 0x55 && b1 === 0xcc);
        } catch(e) { isDuml = false; }

        // Also check: video frames from AoaServicePort are > 1000 bytes
        if (isDuml || dataSize > 1000) {
            videoCount++;

            log("[RC-SEND #" + videoCount + "] size=" + dataSize);
            log("  " + hexDump(dataPtr, dataSize, "TRANSFORMED"));

            // Log byte 72 — the key transformation marker
            if (dataSize > 72) {
                var b72 = dataPtr.add(72).readU8(0);
                log("  BYTE 72 = 0x" + b72.toString(16).toUpperCase() + " (slice_type MUST be 0-7 for valid H.264)");

                var b39 = dataPtr.add(39).readU8(0);
                var b55 = dataPtr.add(55).readU8(0);
                var b56 = dataPtr.add(56).readU8(0);
                log("  Bytes 39/55/56: " + b39.toString(16) + " / " + b55.toString(16) + " " + b56.toString(16));

                // Check bytes 43-44 LE uint16
                var b43 = dataPtr.add(43).readU8(0);
                var b44 = dataPtr.add(44).readU8(0);
                log("  Bytes 43-44 (LE16) = " + ((b43 | (b44 << 8)).toString()));

                // Search for H.264 start codes in transformed payload (from offset 71 onward)
                var nalStarts4 = [];
                for (var i = 71; i < dataSize - 3 && nalStarts4.length < 5; i++) {
                    if (dataPtr.add(i).readU8(0) === 0x00 &&
                        dataPtr.add(i+1).readU8(0) === 0x00 &&
                        dataPtr.add(i+2).readU8(0) === 0x00 &&
                        dataPtr.add(i+3).readU8(0) === 0x01) {
                        nalStarts4.push(i);
                    }
                }

                var nalStarts3 = [];
                for (var i = 71; i < dataSize - 2 && nalStarts3.length < 5; i++) {
                    if (dataPtr.add(i).readU8(0) === 0x00 &&
                        dataPtr.add(i+1).readU8(0) === 0x00 &&
                        dataPtr.add(i+2).readU8(0) === 0x01) {
                        if (i < dataSize - 3 && dataPtr.add(i+3).readU8(0) !== 0x01) {
                            nalStarts3.push(i);
                        }
                    }
                }

                if (nalStarts4.length > 0) {
                    log("  H.264 4-byte start codes @ offsets: " + JSON.stringify(nalStarts4));
                } else if (nalStarts3.length > 0) {
                    log("  H.264 3-byte start codes @ offsets: " + JSON.stringify(nalStarts3));
                } else {
                    log("  NO H.264 start codes found in payload (data fully scrambled?)");
                }

                // Check the first byte after header — often the NAL type indicator
                if (dataSize > 71) {
                    var nalFirstByte = dataPtr.add(71).readU8(0);
                    log("  Byte 71 (first payload byte, often NAL type): 0x" + nalFirstByte.toString(16).toUpperCase());
                    // Slice NAL types: 1-5 for H.264 (slice_base|slice_type where type is 0-7)
                    // AUD: 0x06 (nal_unit_type=0x06, slice type=2 -> 0x66? No — AUD is nal_unit_type=9)
                    // Actually byte = (forbidden_zero_bit<<7) | nal_ref_idc<<5 | nal_unit_type
                    // For IDR slice (type 5, high ref): (0<<7)|(3<<5)|5 = 0x65
                    // For P slice (type 1): (0<<7)|(2<<5)|1 = 0x21 or similar
                    log("  NAL header analysis: 0x" + nalFirstByte.toString(16).toUpperCase() + " = forbidden_bit=" + (nalFirstByte >> 7) + " ref_idc=" + ((nalFirstByte >> 5) & 3) + " type=" + (nalFirstByte & 0x1f));
                }

                log("---");
            }

            // Stop after N frames to avoid flooding
            if (videoCount >= maxFrames) {
                log("[P6] Reached maxFrames=" + maxFrames + ", stopping hooks...");
                // Can't easily remove hook, but we can set a flag via global var
                videoCount = maxFrames + 1; // prevent further processing
            }
        }
    },

    onLeave: function(retval) {
        if (videoCount <= maxFrames && videoCount > 0) {
            // retval might indicate success/failure
        }
    }
});


// ============================================================
// Hook 2: AndroidCoder::CopySurfaceDataToH264 — RAW ENCODE OUTPUT
// Address: 0xbcc028b4
// Converts Unreal Engine texture surface to H.264 encoded data.
// If DJI transforms AFTER encoding, this shows the raw bitstream.
// ============================================================
var androidCoderAddr = Process.getModuleByName("libUE4.so").findExportByName("_ZN12AndroidCoder21CopySurfaceDataToH264ERK12TRefCountPtrI13FRHITexture2DERKjS6_PFvPhiE");
console.log("[P6] AndroidCoder::CopySurfaceDataToH264 -> " + androidCoderAddr);

Interceptor.attach(androidCoderAddr, {
    onEnter: function(args) {
        // args[0] = this (AndroidCoder*)
        // args[1] = TRefCountPtr<FRHITexture2D> texture (input surface)
        // args[2] = const TArray<uint32>& — output encoded buffer
        // args[3] = callback function PFvPhiE

        androidCount++;
        if (androidCount > 100) return; // safety limit

        try {
            var outputBufPtr = args[2]; // TArray<uint32>
            if (outputBufPtr.toInt32() !== 0) {
                // TArray layout on ARM32: Pointer(4B) + Size(4B) + Capacity(4B)
                var bufPtr = outputBufPtr.readPointer();
                var bufSize = outputBufPtr.add(4).readU32();
                var bufCapacity = outputBufPtr.add(8).readU32();

                if (bufSize > 0 && bufSize < 65536 && bufPtr.toInt32() !== 0) {
                    console.log("[AndroidCoder #" + androidCount + "] Raw buffer: ptr=0x" + bufPtr.toInt32().toString(16) + " size=" + bufSize + " (uint32 elements -> " + (bufSize*4) + " bytes)");

                    var byteSize = bufSize * 4; // uint32 array

                    // Check for H.264 start codes in the buffer
                    var hasStartCode = false;
                    for (var i = 0; i < Math.min(byteSize, 1024); i++) {
                        if (bufPtr.add(i).readU8(0) === 0x00 &&
                            bufPtr.add(i+1).readU8(0) === 0x00 &&
                            bufPtr.add(i+2).readU8(0) === 0x00 &&
                            bufPtr.add(i+3).readU8(0) === 0x01) {
                            hasStartCode = true;
                            console.log("[AndroidCoder] H.264 4-byte start code @ offset " + i);

                            // Show context around start code
                            for (var j = 0; j < 8 && i+j < byteSize; j++) {
                                console.log("    [" + (i+j) + "] 0x" + bufPtr.add(i+j).readU8(0).toString(16).toUpperCase());
                            }
                            break;
                        }
                    }

                    if (!hasStartCode) {
                        // Check first 32 bytes for any pattern
                        console.log("[AndroidCoder] No H.264 start code found in first 1KB");
                        console.log("[AndroidCoder] First 32 bytes:");
                        var chunk = [];
                        for (var i = 0; i < 32 && i < byteSize; i++) {
                            chunk.push(bufPtr.add(i).readU8(0).toString(16).padStart(2, '0'));
                        }
                        console.log("    " + chunk.join(" "));
                    }

                    // Check byte 72 — if this is truly raw H.264, byte 72 should be a valid NAL header
                    // (nal_unit_type 1-5 for slices, 7 for SPS, 8 for PPS, etc.)
                    if (byteSize > 72) {
                        var b72 = bufPtr.add(72).readU8(0);
                        console.log("[AndroidCoder] Byte 72 = 0x" + b72.toString(16).toUpperCase() + " (" + b72 + ")");

                        // H.264 NAL header: forbidden_zero_bit (1 bit) | nal_ref_idc (2 bits) | nal_unit_type (5 bits)
                        var forbidden = (b72 >> 7) & 1;
                        var refIdc = (b72 >> 5) & 3;
                        var unitType = b72 & 0x1f;

                        console.log("[AndroidCoder] NAL header decode: forbidden=" + forbidden + " ref_idc=" + refIdc + " type=" + unitType);

                        // Valid NAL unit types we'd expect in raw H.264:
                        // 1 = Coded slice of a non-IDR picture (P-frame slice)
                        // 5 = IDR picture (I-frame)
                        // 6 = SEI
                        // 7 = SPS
                        // 8 = PPS
                        // 9 = AUD
                        // 10 = STAP-A
                        // 15 = FU-A

                        if (unitType <= 15 || unitType === 20) {
                            console.log("[AndroidCoder] *** Byte 72 looks like a VALID H.264 NAL header! This may be RAW data. ***");
                        } else {
                            console.log("[AndroidCoder] Byte 72 type=" + unitType + " is NOT a valid H.264 NAL unit type — data already transformed");
                        }
                    }

                    // Log the callback function pointer — this is how data flows downstream
                    var callback = args[3];
                    if (callback && callback.toInt32() !== 0) {
                        var cbMod = Process.findModuleByAddress(callback);
                        console.log("[AndroidCoder] Callback: " + callback + (cbMod ? " in " + cbMod.name : ""));
                    }
                } else {
                    console.log("[AndroidCoder] bufSize=" + bufSize + " ptr=0x" + bufPtr.toInt32().toString(16) + " — skipping (too small or null ptr)");
                }
            } else {
                console.log("[AndroidCoder] Output buffer is NULL");
            }
        } catch(e) {
            console.log("[AndroidCoder] Error: " + e.message);
        }
    },

    onLeave: function(retval) {
        // Return value might be status code or void
    }
});


// ============================================================
// Hook 3: DJICoderRunner::Run() — MAIN ENCODING LOOP
// Address: 0xbc646ca4
// This is the core function that processes frames through DJI's pipeline.
// Entry bytes: 00 00 a0 e3 1e ff 2f e1 (ARM32 thunk -> bic pc, r14, r1)
// Likely contains the transformation or calls functions that do.
// ============================================================
var coderRunnerAddr = Process.getModuleByName("libUE4.so").findExportByName("_ZN14DJICoderRunner3RunEv");
console.log("[P6] DJICoderRunner::Run() -> " + coderRunnerAddr);

Interceptor.attach(coderRunnerAddr, {
    onEnter: function(args) {
        // args[0] = this (DJICoderRunner*)
        coderCount++;
        if (coderCount > 1000) return; // safety limit

        try {
            var thisPtr = args[0];

            // DJICoderRunner has a vtable at offset 0, then member data.
            // Let's probe for pointers to frame buffers in the object.
            var potentialBufPtr = null;
            var potentialBufSize = 0;

            // Scan first 128 bytes for pointer-sized values that look like
            // frame buffer references (in libUE4.so range or Android malloc heap)
            for (var i = 4; i < 128; i += 4) {
                var val = thisPtr.add(i).readU32();
                if (val > 0x10000000 && val < 0xf0000000) {
                    try {
                        var testByte = (val + 0).readU8(0);
                        // Look for DUML magic or H.264 signatures in nearby memory
                        if (testByte === 0x55 || testByte === 0x00) {
                            // Check a larger chunk for patterns
                            var dumlCount = 0;
                            for (var j = 0; j < 16 && j < 256; j++) {
                                if ((val + j).readU8(0) === 0x55) dumlCount++;
                            }
                            if (dumlCount > 3) {
                                console.log("[CoderRunner] Potential frame buffer at offset " + i + ": 0x" + val.toString(16) + " (" + dumlCount + "/16 bytes = 0x55)");
                                potentialBufPtr = val;

                                // Log first 64 bytes
                                var chunk = [];
                                for (var j = 0; j < Math.min(64, 128); j++) {
                                    chunk.push((val + j).readU8(0).toString(16).padStart(2, '0'));
                                }
                                console.log("    " + chunk.join(" "));

                                // Check byte at offset ~72 within this buffer
                                if (dumlCount > 3) {
                                    var b72 = (val + 72).readU8(0);
                                    console.log("    Byte 72 in this buffer: 0x" + b72.toString(16).toUpperCase());
                                }

                                break; // only log first hit
                            }
                        }
                    } catch(e) {
                        // Not readable or not a valid pointer — skip
                    }
                }
            }

            if (!potentialBufPtr) {
                console.log("[CoderRunner #" + coderCount + "] this=0x" + thisPtr.toInt32().toString(16) + " (no frame buffer found in member scan)");
            }

        } catch(e) {
            // Object may not be fully initialized yet
        }
    },

    onLeave: function(retval) {
        // Run() returns void or status
    }
});


// ============================================================
// Hook 4: RcInputMng::GetVideoSendFun — trace video send setup
// ============================================================
var rcMod = Process.getModuleByName("libUE4.so");
var getVideoSendAddr = null;
var foundExports = false;

rcMod.enumerateExports().forEach(function(e) {
    if (e.name && (e.name.indexOf('RcInputMng15GetVideoSendFun') !== -1 || e.name.indexOf('RcInputMngImplement15GetVideoSendFun') !== -1)) {
        getVideoSendAddr = e.address;
        console.log("[P6] GetVideoSendFun -> " + getVideoSendAddr);
    }
});

if (getVideoSendAddr) {
    Interceptor.attach(getVideoSendAddr, {
        onLeave: function(retval) {
            var funPtr = retval;
            if (funPtr.toInt32() !== 0) {
                var foundMod = Process.findModuleByAddress(funPtr);
                console.log("[VideoSend] Function pointer: " + funPtr + (foundMod ? " in " + foundMod.name : ""));
                // Try to find what function this is — search known addresses
                if (funPtr.toInt32() === sendFrameAddr.toInt32()) {
                    console.log("[VideoSend] >>> This IS FDjiRcTransferFrame::SendFrameToRc!");
                }
            }
        }
    });
} else {
    console.log("[P6] GetVideoSendFun not found as export");
}


// ============================================================
// Helper: log function (console only, no file I/O)
// ============================================================
function log(msg) {
    console.log(msg);
}


// ============================================================
// Startup banner and periodic stats
// ============================================================
console.log("=== DJI Phase 6 Transform Capture ===");
console.log("Target: Find DJI byte-level transformation applied to H.264 bitstream");
console.log("Hooks on SendFrameToRc, AndroidCoder::CopySurfaceDataToH264, DJICoderRunner::Run");
console.log("Will capture up to " + maxFrames + " video frames.");

setInterval(function() {
    console.log("[STATS] RC-SENDS=" + rcCount + " ANDROID_CODER=" + androidCount + " CODER_RUN=" + coderCount + " FRAMES_CAPTURED=" + videoCount);
}, 15000);
