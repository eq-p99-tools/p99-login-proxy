//! Adapt the two transport envelopes to the same login codec. The ACK
//! exists only in the codec input. It must never travel on the wire.
use crate::{
    build_ack, build_combined, combined::split_combined, login::app_opcode, transport_opcode,
    AppOp, DesKeyIv, LoginPacket, TransportOp,
};

pub fn parse(packet: &[u8], key: DesKeyIv) -> Option<LoginPacket> {
    if transport_opcode(packet) != TransportOp::Packet as u16
        || app_opcode(packet.get(4..)?) != AppOp::Login as u16
    {
        return None;
    }
    let combined = build_combined(&[&build_ack(0), packet]).ok()?;
    LoginPacket::parse(&combined, key)
}

/// Preserve the original envelope, including on a failed rewrite.
pub fn restore(original: &[u8], rewritten: Vec<u8>) -> Vec<u8> {
    if transport_opcode(original) != TransportOp::Packet as u16 {
        return rewritten;
    }
    match split_combined(&rewritten).as_slice() {
        [_, login] if transport_opcode(login) == TransportOp::Packet as u16 => login.clone(),
        _ => original.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_fallback_stays_standalone_and_uses_the_next_sequence() {
        let key = DesKeyIv {
            key: crate::DEFAULT_DES_KEY,
            iv: crate::DEFAULT_DES_IV,
        };
        let bytes = crate::build_login_combined("row", "typed", key).unwrap();
        let packet = split_combined(&bytes).remove(1);
        let mut retry = crate::SsoRetryState::default();
        retry.arm(packet.clone());
        let sent =
            crate::fire_sso_retry(3, &mut retry, &mut crate::ProxySessionState::default()).unwrap();
        assert_eq!(sent.len(), 2);
        assert_eq!(transport_opcode(&sent[1]), TransportOp::Packet as u16);
        assert_eq!(
            crate::get_sequence(&sent[1], 0),
            crate::get_sequence(&packet, 0) + 1
        );
        assert!(sent[1][4..] == packet[4..]);
    }
}
