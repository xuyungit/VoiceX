//! The test server reads the same binary frames the production client sends.
use super::*;
use std::io::Read;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use voicex_core::local_asr::Cancel;

async fn endpoint(mode: AsrPipelineMode) -> (TcpListener, AppSettings) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let path = if mode.is_batch() {
        "bigmodel_nostream"
    } else {
        "bigmodel_async"
    };
    let s = AppSettings {
        asr_provider_type: "volcengine".into(),
        asr_app_key: "test-app".into(),
        asr_access_key: "test-access".into(),
        asr_resource_id: "test-resource".into(),
        asr_ws_url: format!("ws://{}/{}", listener.local_addr().unwrap(), path),
        enable_nonstream: mode == AsrPipelineMode::RealtimeWithFinalPass,
        dictionary_text: "甲\n乙".into(),
        end_window_size: Some(900),
        force_to_speech_time: None,
        ..Default::default()
    };
    (listener, s)
}

async fn frame(ws: &mut Peer) -> (u8, Vec<u8>) {
    let packet = ws.next().await.unwrap().unwrap().into_data();
    let offset = if packet[1] & 1 == 1 { 8 } else { 4 };
    let len = u32::from_be_bytes(packet[offset..offset + 4].try_into().unwrap());
    assert_eq!(len as usize, packet.len() - offset - 4);
    let mut decoded = Vec::new();
    flate2::read::GzDecoder::new(&packet[offset + 4..])
        .read_to_end(&mut decoded)
        .unwrap();
    (packet[1], decoded)
}

async fn accept(listener: TcpListener, mode: AsrPipelineMode, probe: bool) -> Peer {
    let mut ws = tokio_tungstenite::accept_hdr_async(
        listener.accept().await.unwrap().0,
        move |req: &Request, res: Response| {
            let h = req.headers();
            assert_eq!(h["X-Api-App-Key"], "test-app");
            assert_eq!(h["X-Api-Access-Key"], "test-access");
            assert_eq!(h["X-Api-Resource-Id"], "test-resource");
            assert_eq!(
                req.uri().path(),
                if mode.is_batch() {
                    "/bigmodel_nostream"
                } else {
                    "/bigmodel_async"
                }
            );
            Ok(res)
        },
    )
    .await
    .unwrap();
    let (flags, payload) = frame(&mut ws).await;
    assert_eq!(flags, 0x10);
    let json: Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(json["audio"]["rate"], 16_000);
    let r = &json["request"];
    assert_eq!(
        r["enable_nonstream"],
        mode == AsrPipelineMode::RealtimeWithFinalPass
    );
    assert_eq!(r["end_window_size"], 900);
    assert!(r["force_to_speech_time"].is_null());
    if probe {
        assert!(r.get("corpus").is_none());
    } else {
        let corpus: Value = serde_json::from_str(r["corpus"]["context"].as_str().unwrap()).unwrap();
        assert_eq!(corpus["hotwords"][1]["word"], "乙");
    }
    ws
}
async fn reply(ws: &mut Peer, flags: u8, result: Value) {
    let data = serde_json::to_vec(&json!({"result":result})).unwrap();
    let mut packet = vec![0x11, flags, 0x10, 0];
    if flags == 0xf0 {
        packet.extend_from_slice(&45000001_u32.to_be_bytes());
    }
    packet.extend_from_slice(&(data.len() as u32).to_be_bytes());
    packet.extend(data);
    ws.send(Message::Binary(packet.into())).await.unwrap();
}
async fn open_live(bus: &Bus, mode: AsrPipelineMode) -> (Live, Feed, Peer) {
    let (listener, settings) = endpoint(mode).await;
    let config = Realtime::new(&settings, None);
    let (tx, rx) = crossbeam_channel::unbounded();
    let (live, start) = begin(tx, Route::Volcengine(mode));
    let mut feed = start.open(1, 48_000).unwrap();
    let Job::Stream(connection) = rx.recv().unwrap() else {
        panic!()
    };
    tokio::spawn(connection.run(bus.clone(), config));
    feed.append(&[7; 4800]).unwrap();
    let mut ws = accept(listener, mode, false).await;
    assert_eq!(frame(&mut ws).await, (0x21, [7, 0].repeat(1600)));
    (live, feed, ws)
}

#[tokio::test]
async fn live_and_native_final_pass_only_deliver_the_terminal_revision() {
    timeout(Duration::from_secs(5),async {
        for mode in [AsrPipelineMode::Realtime,AsrPipelineMode::RealtimeWithFinalPass]{
            let (bus,events)=async_channel::unbounded();
            let (_live,feed,mut ws)=open_live(&bus,mode).await;
            let mut hud=HudSharedState::new();
            reply(&mut ws,0x90,json!({"text":"今天","definite":true})).await;
            display(&events,&mut hud,"今天",2).await;
            reply(&mut ws,0x90,json!({"text":"今天晴添","prefetch":true,"utterances":[{"text":"今天","definite":true}]})).await;
            display(&events,&mut hud,"今天晴添",2).await;
            assert!(events.is_empty());
            feed.finish(1,&bus,None).unwrap();
            assert!(matches!(events.recv().await,Ok(Event::StreamClosed(1,100,None, _))));
            assert_eq!(frame(&mut ws).await,(0x22,vec![]));
            reply(&mut ws,0x92,json!({"text":"今天晴天。"})).await;
            display(&events,&mut hud,"今天晴天。",5).await;
            assert!(matches!(events.recv().await,Ok(Event::StreamDone(1,s,m)) if s=="今天晴天。" && m==mode.volcengine_model()));
            assert!(events.is_empty());
        }
    }).await.unwrap();
}

#[tokio::test]
async fn fixed_prefix_changes_hud_style_without_editing_provider_spacing() {
    timeout(Duration::from_secs(5), async {
        let mode = AsrPipelineMode::RealtimeWithFinalPass;
        let (bus, events) = async_channel::unbounded();
        let (_live, feed, mut ws) = open_live(&bus, mode).await;
        let mut hud = HudSharedState::new();
        for text in ["这个模型的 API key", "这个 模型的 API key"] {
            reply(
                &mut ws,
                0x90,
                json!({"text": text, "utterances": [
                    {"text": text, "additions": {"fixed_prefix_result":"这个"}}
                ]}),
            )
            .await;
            display(&events, &mut hud, text, 2).await;
        }
        feed.finish(1, &bus, None).unwrap();
        assert!(matches!(events.recv().await, Ok(Event::StreamClosed(..))));
        assert_eq!(frame(&mut ws).await, (0x22, vec![]));
        let final_text = "这个 模型的 API key";
        reply(&mut ws, 0x92, json!({"text": final_text})).await;
        display(&events, &mut hud, final_text, final_text.chars().count()).await;
        assert!(matches!(events.recv().await, Ok(Event::StreamDone(_, s, _)) if s == final_text));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nostream_uses_the_closed_recording_and_a_single_batch_result() {
    timeout(Duration::from_secs(5), async {
        let mode = AsrPipelineMode::Batch;
        let (listener, settings) = endpoint(mode).await;
        let config = Realtime::new(&settings, None);
        let mut audio = Audio::new(48_000).unwrap();
        audio.append(&[5; 7200]).unwrap();
        let req = batch::Request {
            route: Route::Volcengine(mode),
            id: 3,
            audio,
            opus: None,
            realtime: None,
            cancel: Cancel::default(),
        };
        let task = tokio::spawn(req.run_volcengine(config));
        let mut ws = accept(listener, mode, false).await;
        assert_eq!(frame(&mut ws).await, (0x21, [5, 0].repeat(1600)));
        assert_eq!(frame(&mut ws).await, (0x21, [5, 0].repeat(800)));
        assert_eq!(frame(&mut ws).await, (0x22, vec![]));
        reply(&mut ws, 0x92, json!({"text":"整段结果"})).await;
        let Some(Event::BatchDone(3, result)) = task.await.unwrap() else {
            panic!()
        };
        assert_eq!(result.text, "整段结果");
        assert_eq!(result.duration_ms, 150);
        assert_eq!(result.model, mode.volcengine_model());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rejected_stream_stops_before_key_up_and_cancel_cannot_deliver_stale_text() {
    timeout(Duration::from_secs(5),async{
        let (bus,events)=async_channel::unbounded();
        let (live,feed,mut ws)=open_live(&bus,AsrPipelineMode::Realtime).await;
        reply(&mut ws,0xf0,json!("test-access")).await;
        assert!(matches!(events.recv().await,Ok(Event::Failed(1,message)) if !message.contains("test-access")));
        drop((live,feed,ws));
        let (live,feed,mut ws)=open_live(&bus,AsrPipelineMode::Realtime).await;
        drop(live);
        assert!(!matches!(ws.next().await,Some(Ok(Message::Binary(_)))));
        drop(feed);
        assert!(events.is_empty());
    }).await.unwrap();
}

#[tokio::test]
async fn settings_probe_uses_sample_audio_without_dictionary_or_history() {
    timeout(Duration::from_secs(7), async {
        let mode = AsrPipelineMode::RealtimeWithFinalPass;
        let (listener, mut settings) = endpoint(mode).await;
        settings.enable_asr_context = true;
        sample::strip_context(&mut settings);
        let task = tokio::spawn(sample::stream(Realtime::new(&settings, None)));
        let mut ws = accept(listener, mode, true).await;
        let mut sent = 0;
        loop {
            let (kind, pcm) = frame(&mut ws).await;
            if kind == 0x22 {
                break;
            }
            sent += pcm.len();
        }
        assert!(sent > 3200);
        reply(&mut ws, 0x92, json!({"text":"示例语音"})).await;
        assert_eq!(task.await.unwrap().unwrap(), "示例语音");
    })
    .await
    .unwrap();
}
