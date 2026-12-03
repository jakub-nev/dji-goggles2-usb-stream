#!/usr/bin/env python3
"""
Direct Frida Gadget communication test.
Connects to the embedded gadget via TCP and loads scripts without attaching.
"""

import socket
import json
import sys
from pathlib import Path
import time

GADGET_HOST = "localhost"
GADGET_PORT = 27042
TOKEN = (Path(__file__).resolve().parents[1] / '.frida-token').read_text().strip()  # kept out of git

def send_command(sock, command):
    """Send a JSON-RPC command to the gadget."""
    data = json.dumps(command)
    sock.sendall(data.encode() + b'\n')

def receive_response(sock):
    """Receive a JSON-RPC response from the gadget."""
    data = b''
    while True:
        chunk = sock.recv(4096)
        if not chunk:
            break
        data += chunk
        try:
            return json.loads(data.decode())
        except json.JSONDecodeError:
            continue

def test_connection():
    """Test basic connection to the gadget."""
    try:
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        sock.connect((GADGET_HOST, GADGET_PORT))
        sock.settimeout(5)
        print("[+] Connected to gadget at localhost:27042")

        # Try sending a simple command
        # Frida gadget uses JSON-RPC 2.0 protocol
        send_command(sock, {
            "jsonrpc": "2.0",
            "method": "inspect",
            "params": {},
            "id": 1
        })

        response = receive_response(sock)
        print(f"[+] Response: {response}")
        sock.close()
        return True
    except Exception as e:
        print(f"[-] Connection failed: {e}")
        import traceback
        traceback.print_exc()
        return False

def main():
    """Main test function."""
    try:
        # Check if port is actually forwarded
        import subprocess
        result = subprocess.run(['adb', 'forward', '--list'],
                              capture_output=True, text=True, timeout=5)
        forwards = result.stdout
        print("[*] Current ADB forwards:")
        for line in forwards.split('\n'):
            if '27042' in line:
                print(f"  {line}")

        # Test connection
        success = test_connection()
        if success:
            print("\n[+] Direct gadget communication working!")
            return 0
        else:
            print("\n[-] Direct gadget communication failed")
            return 1
    except Exception as e:
        print(f"[-] Error: {e}")
        import traceback
        traceback.print_exc()
        return 1

if __name__ == "__main__":
    sys.exit(main())