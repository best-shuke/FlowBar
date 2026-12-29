"""Select distinct loopback ports for isolated FlowBar test listeners."""
import random
import socket


def loopback_ports(count=3):
    # Keep out of the default ephemeral ranges. In particular, a mock UDP
    # resolver using port zero must not take the core's DNS port on Windows.
    ports = []
    for port in random.sample(range(20000, 30000), count + 100):
        address = ('127.0.0.1', port)
        with socket.socket() as tcp, socket.socket(type=socket.SOCK_DGRAM) as udp:
            try:
                tcp.bind(address)
                udp.bind(address)
            except OSError:
                continue
        ports.append(port)
        if len(ports) == count:
            return ports
    raise RuntimeError('could not find free TCP and UDP loopback ports')
