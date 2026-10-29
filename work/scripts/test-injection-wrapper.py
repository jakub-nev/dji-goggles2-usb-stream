#!/usr/bin/env python3
"""
Wrapper to run the Frida injection script and test frame construction.
"""

import frida
import os
import sys
import time
import json

def main():
    try:
        # Connect to Frida gadget on the phone
        print(f"[*] Connecting to Frida gadget at {os.environ['FRIDA_HOST']}...")
        device = frida.get_device_manager().add_remote_device(os.environ["FRIDA_HOST"])
        print(f"[+] Connected to: {device.name}")

        # Get the DJI/Gadget process
        print("[*] Finding processes...")
        pid = None
        for proc in device.enumerate_processes():
            if "Gadget" in proc.name or "dji" in proc.name.lower():
                pid = proc.pid
                print(f"[+] Found: {proc.name} (pid={pid})")
                break

        # Also check applications
        if not pid:
            for app in device.enumerate_applications():
                if "dji" in app.identifier.lower():
                    pid = app.pid
                    print(f"[+] Found app: {app.name} (pid={pid})")
                    break

        if not pid:
            # Try the PID we know about
            pid = 27817
            print(f"[+] Using known PID: {pid}")

        # Attach to the process
        print(f"[*] Attaching to PID {pid}...")
        session = device.attach(pid)
        print(f"[+] Attached to process")

        # Load our injection script
        print("[*] Loading injection script...")
        with open("inject-dji-frames.js", "r") as f:
            script_code = f.read()

        script = session.create_script(script_code)
        script.on("message", lambda msg, data: print(f"  [SCRIPT] {msg}"))
        script.load()
        print(f"[+] Script loaded successfully")

        # Wait a moment for auto-hook
        time.sleep(2)

        # Test frame construction via RPC
        print("\n[*] Testing frame construction...")
        try:
            result = script.exports.sync.injectFrames(3)
            print(f"[+] Injection result: {result}")
        except Exception as e:
            print(f"[-] RPC call failed: {e}")

        # Get status
        time.sleep(2)
        try:
            status = script.exports.sync.getStatus()
            print(f"[+] Status: {status}")
        except Exception as e:
            print(f"[-] Status check failed: {e}")

        # Dump header for verification
        try:
            header = script.exports.sync.dumpHeader()
            print(f"\n[*] Sample Header Dump:")
            print(header)
        except Exception as e:
            print(f"[-] Header dump failed: {e}")

        # Wait to see frame capture
        print("\n[*] Waiting for live frame capture...")
        time.sleep(15)

        # Final status
        try:
            status = script.exports.sync.getStatus()
            print(f"[+] Final Status: {status}")
        except Exception as e:
            print(f"[-] Final status check failed: {e}")

        print("\n[+] Test complete!")
        return 0

    except Exception as e:
        print(f"[-] Error: {e}")
        import traceback
        traceback.print_exc()
        return 1

if __name__ == "__main__":
    sys.exit(main())