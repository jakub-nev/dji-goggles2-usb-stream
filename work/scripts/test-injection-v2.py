#!/usr/bin/env python3
"""
Direct Frida injection test - connects via socket and executes scripts.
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

        # List what we can see
        print("[*] Enumerating processes...")
        try:
            procs = device.enumerate_processes()
            for p in procs[:10]:
                print(f"  Process: {p.name} (pid={p.pid})")
        except Exception as e:
            print(f"  Process enumeration failed: {e}")

        print("[*] Enumerating applications...")
        try:
            apps = device.enumerate_applications()
            for a in apps[:10]:
                print(f"  App: {a.name} ({a.identifier}) pid={a.pid}")
        except Exception as e:
            print(f"  App enumeration failed: {e}")

        # The Gadget IS the DJI app with Frida injected
        # Try attaching to PID we know about
        known_pids = [27817, 32704]
        pid = None

        for test_pid in known_pids:
            try:
                print(f"[*] Trying to attach to PID {test_pid}...")
                session = device.attach(test_pid)
                pid = test_pid
                print(f"[+] Successfully attached to PID {pid}")
                break
            except Exception as e:
                print(f"  PID {test_pid} failed: {e}")
                continue

        if not pid:
            print("[-] Could not attach to any known PID")
            return 1

        # Load our injection script directly
        print("[*] Loading injection script...")
        with open("inject-dji-frames.js", "r") as f:
            script_code = f.read()

        script = session.create_script(script_code)

        message_count = [0]
        def on_message(msg, data):
            message_count[0] += 1
            if message_count[0] <= 20:  # Only print first 20 messages
                print(f"  [MSG#{message_count[0]}] {msg}")

        script.on("message", on_message)
        script.load()
        print(f"[+] Script loaded, messages received: {message_count[0]}")

        # Wait for auto-hook to fire
        time.sleep(3)
        print(f"[*] After wait - messages: {message_count[0]}")

        # Test RPC interface
        print("\n[*] Testing RPC exports...")
        try:
            # Check what exports are available
            print("[*] Available exports:", dir(script.exports.sync))
        except Exception as e:
            print(f"  Export check failed: {e}")

        # Try frame construction
        try:
            result = script.exports.sync.injectFrames(2)
            print(f"[+] injectFrames result: {result}")
        except Exception as e:
            print(f"  injectFrames failed: {e}")

        time.sleep(2)

        # Get status
        try:
            status = script.exports.sync.getStatus()
            print(f"[+] getStatus result: {status}")
        except Exception as e:
            print(f"  getStatus failed: {e}")

        # Dump header
        try:
            header = script.exports.sync.dumpHeader()
            lines = header.split('\n')[:30]  # First 30 lines
            print(f"\n[*] Sample Header (first 30 lines):")
            for line in lines:
                print(f"  {line}")
        except Exception as e:
            print(f"  dumpHeader failed: {e}")

        # Wait for live frames
        print("\n[*] Waiting 15s for live frame capture...")
        for i in range(15):
            time.sleep(1)
            if message_count[0] > 0 and (i + 1) % 5 == 0:
                print(f"  ...{i+1}s elapsed, {message_count[0]} messages")

        # Final status
        try:
            status = script.exports.sync.getStatus()
            print(f"[+] Final Status: {status}")
        except Exception as e:
            print(f"  Final status failed: {e}")

        print("\n[+] Test complete!")
        return 0

    except Exception as e:
        print(f"[-] Error: {e}")
        import traceback
        traceback.print_exc()
        return 1

if __name__ == "__main__":
    sys.exit(main())