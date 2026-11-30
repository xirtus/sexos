# Tether bridge Fax reservations

The host bridge can require a Fax reservation for every mutating device RPC. Set `TETHER_FAX_LEASE_KEY` to a private 43-character base64url key in the bridge service and in authorized local CLI processes. An invalid supplied value prevents bridge startup. The bridge’s control listener is loopback-only. Keep the key out of shell arguments, agent configuration, and logs.

A guarded bridge still permits observation, subject to the device’s existing controls. The device continues to enforce its capability mode and kill switch. Mutating requests sent by the bridge’s MCP subprocess have no authorization key and are refused. Guarded screenshots read a capture already present on SexOS. The legacy fallback creates a fresh file and is disabled in guarded mode.

- `status` reports `fax_guarded`, `fax_reservation`, and `fax_session`. The session identifier is stable for a paired connection and changes when the connection or bridge process is replaced. It is empty while disconnected.
- `fax_reserve` accepts `ttl_ms` from 1 to 45,000. Send the current `session` from status to bind the request across bridge restarts. The caller must be `fax-` followed by 20 lowercase hexadecimal characters. The holder can refresh its reservation while its mutation runs.
- `fax_release` releases the holder’s current idle reservation. The next caller waits until the bridge has finished the current RPC, even if the reservation expires while the RPC runs.

Use the Fax lease and Tether reservation together. A timeout or disconnect may leave the device outcome unknown. Check the device through the existing Fax reconciliation flow before giving the next operator the window. The bridge rejects a stale session binding and never transfers an in-progress upload to a replacement connection.
