use plasma_ipc::{
    read_frame, write_frame, IpcClient, IpcListener, IpcRequest, IpcResponse, RequestEnvelope,
    ResponseEnvelope, IPC_VERSION,
};
use plasma_platform::PlasmaPaths;

#[tokio::test]
async fn test_ipc_roundtrip_ping() {
    let dir = std::env::temp_dir().join(format!(
        "plasma-ipc-test-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let paths = PlasmaPaths::new(&dir);
    let _ = std::fs::create_dir_all(&dir);
    let endpoint = paths.ipc_endpoint.clone();

    let mut listener = IpcListener::bind(&endpoint).expect("bind ipc");
    let server = tokio::spawn(async move {
        let mut stream = listener.accept().await.expect("accept");
        let req: RequestEnvelope = read_frame(&mut stream).await.unwrap().unwrap();
        assert!(matches!(req.request, IpcRequest::Ping));
        let resp = ResponseEnvelope {
            version: IPC_VERSION,
            id: req.id,
            response: IpcResponse::Pong {
                version: "0.1.0".into(),
                pid: 1234,
                uptime_secs: 5,
            },
        };
        write_frame(&mut stream, &resp).await.unwrap();
    });

    let client = IpcClient::new(endpoint);
    let (ver, pid, up) = client.ping().await.expect("ping ok");
    assert_eq!(ver, "0.1.0");
    assert_eq!(pid, 1234);
    assert_eq!(up, 5);
    server.await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
