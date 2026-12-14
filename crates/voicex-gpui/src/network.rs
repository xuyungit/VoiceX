// The ordinary local WebSocket fixtures use ws://. Exercise the same
// wss:// connector as Edge without opening a socket or using a real host.
#[tokio::test]
async fn secure_websocket_starts_a_tls_handshake() {
    use tokio::io::AsyncReadExt;
    let (client, mut peer) = tokio::io::duplex(4096);
    let handshake = tokio_tungstenite::client_async_tls("wss://localhost/", client);
    let server = async move {
        let record = peer.read_u8().await.unwrap();
        assert_eq!(record, 0x16, "expected a TLS handshake");
    };
    let (result, ()) = tokio::join!(handshake, server);
    assert!(result.is_err(), "the peer closed without a handshake reply");
}
