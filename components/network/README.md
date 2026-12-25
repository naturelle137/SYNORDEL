# Network service

IPv4 with DHCP, DNS, TCP and UDP (smoltcp) between one `Nic` and the clients of
`Network` and `NetworkStatus` (`contracts/network.sidl`). No IPv6.

- A grant of kind `network` names `host:port/tcp|udp`. The service reads the
  grants from the manifest and knows the caller by the component id `init`
  gives the connection. Names are resolved here; there are no sockets.
- Refused: unnamed endpoints, address literals (`lib/contracts/src/endpoint.rs`)
  and names with any answer that is private, reserved, on the own subnet, the
  gateway or the name server (`src/address.rs`).
- Limits: 8 connections per component, 64 in all, 15 s for an answer.
- Setting `network.enabled`: off disables the adapter and drops the stack. Off
  too until the setting is known.
- A new adapter or a restart of this service closes every connection; clients
  connect anew.
- TLS is not part of the system yet.
- Tests: `tests/service.rs` (host, against `tools/netpeer`, damaged frames),
  `tests/system/network.steps`.
