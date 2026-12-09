/// Parse a raw UDP packet to extract the local ICE ufrag from a STUN Binding Request's
/// `USERNAME` attribute (if present).
///
/// Validates the RFC 5389 / RFC 7983 STUN header before scanning attributes so non-STUN
/// traffic (RTP/RTCP, DTLS) and malformed packets are rejected without allocating.
pub fn extract_local_ufrag(data: &[u8]) -> Option<&str> {
    if data.len() < 20 {
        return None;
    }

    // RFC 5389 §6 / RFC 7983 §7: top two bits of STUN packets must be 00
    if data[0] & 0xC0 != 0 {
        return None;
    }

    // Only demultiplex STUN Binding Requests (0x0001)
    let msg_type = u16::from_be_bytes([data[0], data[1]]);
    if msg_type != 0x0001 {
        return None;
    }

    // RFC 5389 §6: message length (excluding the 20-byte header) must be 4-byte aligned
    // and fit within the UDP datagram
    let msg_len = u16::from_be_bytes([data[2], data[3]]) as usize;
    if msg_len & 0x03 != 0 || 20 + msg_len > data.len() {
        return None;
    }

    // STUN magic cookie must be 0x2112A442
    if data[4..8] != [0x21, 0x12, 0xA4, 0x42] {
        return None;
    }

    let end = 20 + msg_len;
    let mut offset = 20;
    while offset + 4 <= end {
        let attr_type = u16::from_be_bytes([data[offset], data[offset + 1]]);
        let attr_len = u16::from_be_bytes([data[offset + 2], data[offset + 3]]) as usize;
        offset += 4;

        // RFC 5389 §15: attributes are padded to 4-byte boundaries within the message
        let padded_len = (attr_len + 3) & !3;
        if offset + padded_len > end {
            return None;
        }

        if attr_type == 0x0006 {
            let username_bytes = &data[offset..offset + attr_len];
            let username_str = std::str::from_utf8(username_bytes).ok()?;
            // ICE STUN USERNAME is formatted as "local_ufrag:remote_ufrag"
            let (local, remote) = username_str.split_once(':')?;
            if local.is_empty() || remote.is_empty() {
                return None;
            }
            return Some(local);
        }

        offset += padded_len;
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_stun(msg_type: u16, attrs: &[(u16, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (ty, val) in attrs {
            body.extend_from_slice(&ty.to_be_bytes());
            body.extend_from_slice(&(val.len() as u16).to_be_bytes());
            body.extend_from_slice(val);
            let pad = (4 - (val.len() % 4)) % 4;
            body.resize(body.len() + pad, 0);
        }

        let mut pkt = Vec::with_capacity(20 + body.len());
        pkt.extend_from_slice(&msg_type.to_be_bytes());
        pkt.extend_from_slice(&(body.len() as u16).to_be_bytes());
        pkt.extend_from_slice(&[0x21, 0x12, 0xA4, 0x42]);
        pkt.extend_from_slice(&[0x11; 12]); // transaction id
        pkt.extend_from_slice(&body);
        pkt
    }

    #[test]
    fn extracts_local_ufrag_from_valid_binding_request() {
        let pkt = build_stun(
            0x0001,
            &[(0x0024, &[0, 0, 0, 1]), (0x0006, b"srv1:cli2")],
        );
        assert_eq!(extract_local_ufrag(&pkt), Some("srv1"));
    }

    #[test]
    fn rejects_non_binding_request_and_bad_headers() {
        // STUN Binding Response (0x0101)
        let resp = build_stun(0x0101, &[(0x0006, b"srv1:cli2")]);
        assert_eq!(extract_local_ufrag(&resp), None);

        // Top bits non-zero (RTP-like first byte 0x80)
        let mut rtp = build_stun(0x0001, &[(0x0006, b"srv1:cli2")]);
        rtp[0] = 0x80;
        assert_eq!(extract_local_ufrag(&rtp), None);

        // Unaligned message length
        let mut unaligned = build_stun(0x0001, &[(0x0006, b"srv1:cli2")]);
        unaligned[3] = 5;
        assert_eq!(extract_local_ufrag(&unaligned), None);

        // Declared message length exceeds packet length
        let mut truncated = build_stun(0x0001, &[(0x0006, b"srv1:cli2")]);
        truncated.pop();
        assert_eq!(extract_local_ufrag(&truncated), None);

        // Trailing bytes past declared STUN message length are ignored
        let mut trailing = build_stun(0x0001, &[]);
        trailing.extend_from_slice(&0x0006u16.to_be_bytes());
        trailing.extend_from_slice(&9u16.to_be_bytes());
        trailing.extend_from_slice(b"srv1:cli2\0\0\0");
        assert_eq!(extract_local_ufrag(&trailing), None);
    }

    #[test]
    fn rejects_malformed_username_without_colon_or_empty_part() {
        let no_colon = build_stun(0x0001, &[(0x0006, b"srv1")]);
        assert_eq!(extract_local_ufrag(&no_colon), None);

        let empty_local = build_stun(0x0001, &[(0x0006, b":cli2")]);
        assert_eq!(extract_local_ufrag(&empty_local), None);

        let empty_remote = build_stun(0x0001, &[(0x0006, b"srv1:")]);
        assert_eq!(extract_local_ufrag(&empty_remote), None);
    }
}
