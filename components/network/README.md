# Network service

IPv4 with DHCP, DNS, TCP and UDP (smoltcp) between one `Nic` and the clients of
`Network`, `NetworkStatus`, `NetworkActivity` and `NetworkControl`
(`contracts/network.sidl`). No IPv6.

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
- Activity (`src/activity.rs`), since the service started, per component:
  payload bytes and last contact per granted target, open connections, the 16
  newest refused targets and the number of all refusals. Each list belongs to
  one component, so none pushes out another's. The system log hears of the
  first 8 refusals of a component only.
- `end` drops the service's end of a connection and resets TCP. No `Lease` is
  needed: every operation of a connection goes through the service.
- Setting `network.blocked` (component ids, `src/blocked.rs`): such a component
  gets `Blocked` and its connections are reset. Read before the switch, so
  nothing moves before it is known. A block that cannot be saved holds until
  the service ends; giving back applies only once saved.
- TLS is not part of the system yet.
- Tests: `tests/service.rs` (host, against `tools/netpeer`, damaged frames),
  `tests/system/network.steps`, `network-monitor.steps`.
