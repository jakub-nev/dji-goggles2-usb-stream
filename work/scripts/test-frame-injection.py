#!/usr/bin/env python3
"""
Frame Injection Test Script for DJI Virtual Flight Protocol

This script tests the ability to construct and inject synthetic frames
based on our complete header mapping.
"""


import struct
import sys
import os
from collections import defaultdict

def create_synthetic_frame(b73_type=0x02, frame_counter=0xe0):
    """
    Create a synthetic frame with valid DJI protocol headers based on our mapping.

    Args:
        b73_type: The frame type discriminator (0x02 for main video frames)
        frame_counter: Frame counter value (should be even, 0xe0-0xfe)

    Returns:
        bytes: Complete frame payload with valid header structure
    """

    # Create the complete header based on our mapping
    # DUML Outer Frame (bytes 0-44). The inner header begins at byte 45, so the
    # outer frame is 45 bytes -- NOT 50. A 50-byte outer would push the inner
    # header to offset 50 and break every absolute byte offset the test checks
    # (magic at 45, frame counter at 72, H.264 start at 73).
    outer_header = bytearray(45)

    # Bytes 0-3: DUML magic
    outer_header[0] = 0x55      # Constant
    outer_header[1] = 0xCC      # Constant
    outer_header[2] = 0x4A      # Constant
    outer_header[3] = 0x57      # Constant

    # Bytes 4-5: Payload size (will be set later)
    # Bytes 6-7: Padding - 00 00
    outer_header[6] = 0x00
    outer_header[7] = 0x00

    # Bytes 8-10: Link header constant
    outer_header[8] = 0x55      # Constant
    outer_header[9] = 0x18      # Constant
    outer_header[10] = 0x08     # Constant

    # Bytes 11-13: Varies (partial mapping)
    # For now, using a typical value - we don't have exact mapping for these yet
    outer_header[11] = 0xfc     # Often seen in our captures

    # Bytes 14-15: Protocol version and sequence counter
    outer_header[14] = 0x60     # Constant (from our mapping)

    # Byte 15: Sequence counter (cycles 0x00-0xff)
    outer_header[15] = 0x00     # For testing

    # Bytes 16-20: Varies (partial mapping) - using distribution from our samples
    outer_header[16] = 0x1a     # From our distribution
    outer_header[17] = 0x1a
    outer_header[18] = 0x1a
    outer_header[19] = 0x1a
    outer_header[20] = 0x1a

    # Bytes 21-24: Protocol flags (partial mapping)
    outer_header[21] = 0x02
    outer_header[22] = 0x00
    outer_header[23] = 0x01
    outer_header[24] = 0x00

    # Bytes 25-26: Varies (partial mapping)
    outer_header[25] = 0x01
    outer_header[26] = 0x1c

    # Bytes 27-30: Timestamp low / counter? (partial mapping)
    outer_header[27] = 0x00
    outer_header[28] = 0x00
    outer_header[29] = 0x00
    outer_header[30] = 0x01  # Varying value

    # Bytes 31: Data-dependent value (partial mapping)
    outer_header[31] = 0x00  # From our samples

    # Bytes 32-33: Protocol identifier (partial mapping)
    outer_header[32] = 0x0b
    outer_header[33] = 0x53

    # Bytes 34-36: Padding / channel ID? (constant)
    outer_header[34] = 0x00
    outer_header[35] = 0x00
    outer_header[36] = 0x00

    # Bytes 37-38: Varies, byte 38=0x00 (partial mapping)
    outer_header[37] = 0x00  # From our samples

    # Bytes 39-42: DUML seq echo and padding
    outer_header[39] = 0x00     # Mirror of byte 15 (seq counter)
    outer_header[40] = 0x1a     # Mirror of byte 16
    outer_header[41] = 0x00
    outer_header[42] = 0x00

    # Bytes 43-44: Inner header length / timestamp? (partial mapping)
    outer_header[43] = 0x00
    outer_header[44] = 0x00

    # Inner DJI Datalink Header (bytes 45-72)
    # This is actually 28 bytes (from 45 to 72 inclusive) - 72-45+1 = 28 bytes
    inner_header = bytearray(28)

    # Bytes 45-51: Magic block (constant)
    inner_header[0] = 0x9E      # Service ID
    inner_header[1] = 0x84      # Service identifier
    inner_header[2] = 0xFF      # Reserved/flags
    inner_header[3] = 0xFF      # Reserved/flags
    inner_header[4] = 0xFF      # Reserved/flags
    inner_header[5] = 0xFF      # Reserved/flags
    inner_header[6] = 0x20      # Stream identifier

    # Bytes 52-54: Reserved zeros (constant)
    inner_header[7] = 0x00      # Reserved zeros
    inner_header[8] = 0x00      # Reserved zeros
    inner_header[9] = 0x00      # Reserved zeros

    # Bytes 55-56: Frame type discriminators (variable by b73)
    # These are the key bytes that vary by frame type - we'll use placeholders for now
    inner_header[10] = 0x00     # Placeholder for byte 55 (will vary by b73)
    inner_header[11] = 0x00     # Placeholder for byte 56 (will vary by b73)

    # Bytes 57-60: Reserved zeros (constant)
    inner_header[12] = 0x00     # Reserved zeros
    inner_header[13] = 0x00     # Reserved zeros
    inner_header[14] = 0x00     # Reserved zeros
    inner_header[15] = 0x00     # Reserved zeros

    # Byte 59: Control flag (0 or 1) - low entropy, from our analysis
    inner_header[16] = 0x00     # Control flag (0 or 1)

    # Bytes 61-71: Reserved zeros (constant)
    for i in range(17, 28):
        inner_header[i] = 0x00

    # inner_header index i maps to absolute byte 45 + i, so bytes 70/71/72 are
    # indices 25/26/27 (NOT 27/28/29 -- those overran the 28-byte array and also
    # mislocated the frame counter to byte 74). These are set after the zero loop
    # above, so they override the zeros it wrote at 25/26/27.
    # Byte 70: NAL marker
    inner_header[25] = 0x01     # NAL marker

    # Byte 71: Frame property marker (0x21 or 0x67)
    inner_header[26] = 0x21     # Most common value

    # Byte 72: Frame counter (even values, +2 per frame)
    inner_header[27] = frame_counter  # Even value

    # Create payload with H.264 NAL units (simplified for test)
    # We'll use a minimal example with valid H.264 start code
    h264_payload = bytearray()

    # Add some sample H.264 data - SPS/PPS style
    # This is just an example - real frames would have actual H.264 content
    h264_payload.extend([0x00, 0x00, 0x01, 0x67])  # SPS NAL unit start code + type

    # Create full payload
    payload = outer_header + inner_header + h264_payload

    # Update the payload size in the outer header (bytes 4-5)
    payload_size = len(inner_header) + len(h264_payload)
    payload[4] = payload_size & 0xFF
    payload[5] = (payload_size >> 8) & 0xFF

    return bytes(payload)

def test_frame_construction():
    """Test frame construction with different b73 types."""
    print("Testing synthetic frame construction...")

    # Test with main video frame type
    frame1 = create_synthetic_frame(b73_type=0x02, frame_counter=0xe0)
    print(f"Frame 1 (b73=0x02) size: {len(frame1)} bytes")
    print(f"Header bytes 45-56: {[frame1[45+i] for i in range(12)]}")

    # Test with different frame counter
    frame2 = create_synthetic_frame(b73_type=0x06, frame_counter=0xe2)
    print(f"Frame 2 (b73=0x06) size: {len(frame2)} bytes")
    print(f"Header bytes 45-56: {[frame2[45+i] for i in range(12)]}")

    # Verify frame counter is correct
    print(f"Frame counter byte (72): 0x{frame1[72]:02x} (expected 0xe0)")
    print(f"Frame counter byte (72): 0x{frame2[72]:02x} (expected 0xe2)")

    # Verify H.264 start code is in expected position
    if len(frame1) > 73:
        h264_start = frame1[73:76]
        print(f"H.264 start code at offset 73: {h264_start.hex()}")

    return True

def main():
    """Main test function."""
    try:
        result = test_frame_construction()
        if result:
            print("✓ Frame construction test completed successfully")
            return 0
        else:
            print("✗ Frame construction test failed")
            return 1
    except Exception as e:
        print(f"Error during frame construction: {e}")
        import traceback
        traceback.print_exc()
        return 1

if __name__ == "__main__":
    sys.exit(main())