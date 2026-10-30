#!/bin/bash
# Bind RNDIS driver to DJI goggles USB device
# This may enable video over the network path (IF1 CDC Data)

DEVICE="2ca3 0020"

echo "Binding rndis_host driver for $DEVICE..."
printf '%s\n' "$DEVICE" | sudo tee /sys/bus/usb/drivers/rndis_host/bind > /dev/null

echo "Waiting for network interface..."
sleep 2

# Show new interfaces
echo "Network interfaces:"
ip addr show | grep -A2 "rndis\|eth.*state UP\|ether"

# Configure the interface
echo "Configuring IP..."
sudo ip link set dev $(ip -o link show | grep -oP '^\d+: \K\S+' | grep -v lo | head -1) up 2>/dev/null

# Try to get an IP via DHCP or set static
echo "Setting static IP on RNDIS interface..."
RNDIS_IF=$(ip -o link show | grep -iE 'rndis|eth[0-9]' | head -1 | cut -d: -f2 | tr -d ' ')
if [ -n "$RNDIS_IF" ]; then
    sudo ip addr add 192.168.1.100/24 dev "$RNDIS_IF" 2>/dev/null
    sudo ip link set dev "$RNDIS_IF" up 2>/dev/null
    echo "Configured: $RNDIS_IF at 192.168.1.100"
else
    echo "No RNDIS interface found. Check: ip link show"
fi

echo "---"
echo "Next: capture IF1 with Python libusb or send H.264 over UDP"
