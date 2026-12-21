//! The process's TLS crypto: aws-lc-rs, which prefers the post-quantum hybrid X25519MLKEM768 with
//! servers that have it (the relay does). ring, rustls' other provider here (through ureq), doesn't.

/// Call first thing in `main`: with two providers built in, rustls picks none by itself and the first
/// `wss://` connection would panic.
pub fn install() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

#[cfg(test)]
mod tests {
    #[test]
    fn prefers_post_quantum() {
        super::install();
        let provider = rustls::crypto::CryptoProvider::get_default().unwrap();
        assert_eq!(provider.kx_groups[0].name(), rustls::NamedGroup::X25519MLKEM768);
    }

    /// Needs network: `cargo test -p winfer-connect -- --ignored relay_tls`.
    #[test]
    #[ignore]
    fn relay_tls_is_post_quantum() {
        use tokio_tungstenite::MaybeTlsStream;
        super::install();
        let relay = crate::peers::DEFAULT_RELAY_URL;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        // A made-up room, deleted right after.
        let room = crate::keys::PairKeys::derive(&crate::crypto::random()).room;
        let url = crate::transport::relay_url(relay, &room, &crate::crypto::b64(&crate::crypto::random::<16>()));
        let group = rt.block_on(async {
            let (ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
            let MaybeTlsStream::Rustls(tls) = ws.get_ref() else { panic!("not TLS") };
            tls.get_ref().1.negotiated_key_exchange_group().map(|g| g.name())
        });
        crate::transport::delete_room(relay, &room).unwrap();
        assert_eq!(group, Some(rustls::NamedGroup::X25519MLKEM768));
    }
}
