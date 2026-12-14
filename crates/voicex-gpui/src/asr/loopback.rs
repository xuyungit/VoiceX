//! Opt-in, synthetic PCM over a real loopback WebSocket. No credential store,
//! foreground application, audio device or Internet service is needed.
use super::*;
use crate::hud::{
    self,
    state::{HudMode, HudSharedState},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};

type Peer = WebSocketStream<TcpStream>;
type Events = async_channel::Receiver<Event>;

async fn read(ws: &mut Peer) -> Value {
    let frame = ws.next().await.unwrap().unwrap();
    serde_json::from_str(frame.to_text().unwrap()).unwrap()
}

async fn open(bus: &Bus, id: u64) -> (Live, Feed, Peer) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (tx, jobs) = crossbeam_channel::unbounded();
    let (live, request) = begin(tx);
    let mut audio = request.open(id, 48_000).unwrap();
    let Job::Stream(connection) = jobs.try_recv().unwrap() else {
        panic!()
    };
    let config = QwenRealtimeConfig {
        qwen_ws_url: format!("ws://{}/api-ws/v1/realtime", listener.local_addr().unwrap()),
        qwen_api_key: "synthetic-asr".into(),
        qwen_language: "zh".into(),
        qwen_model: MODEL.into(),
        hotwords: vec![],
        enable_diagnostics: false,
    };
    tokio::spawn(connection.run(bus.clone(), config));
    // Audio can arrive while the connection is still being established.
    audio.append(&[7; 4800]).unwrap();
    let mut ws = accept_async(listener.accept().await.unwrap().0)
        .await
        .unwrap();
    let update = read(&mut ws).await;
    assert_eq!(update["type"], "session.update");
    assert_eq!(update["session"]["sample_rate"], 16000);
    assert_eq!(
        update["session"]["input_audio_transcription"]["language"],
        "zh"
    );
    let chunk = read(&mut ws).await;
    assert_eq!(chunk["type"], "input_audio_buffer.append");
    assert_eq!(
        STANDARD.decode(chunk["audio"].as_str().unwrap()).unwrap(),
        [7, 0].repeat(1600)
    );
    (live, audio, ws)
}

async fn send(ws: &mut Peer, payload: Value) {
    ws.send(Message::Text(payload.to_string().into()))
        .await
        .unwrap();
}

async fn display(events: &Events, hud: &mut HudSharedState, expected: &str, count: usize) {
    let Event::Transcript(1, event) = events.recv().await.unwrap() else {
        panic!("expected transcript")
    };
    hud::transcript(hud, event);
    assert_eq!(hud.raw_display_text(), expected);
    assert_eq!(hud.committed_chars, count);
}

#[tokio::test]
async fn interim_revisions_continue_after_one_sentence_and_release_flushes_the_tail() {
    timeout(Duration::from_secs(5), async {
        let (bus, events) = async_channel::unbounded();
        let (_live, mut audio, mut ws) = open(&bus, 1).await;
        let mut state = HudSharedState::new();
        state.mode = HudMode::PushToTalk;
        let partial = "conversation.item.input_audio_transcription.text";
        let done = "conversation.item.input_audio_transcription.completed";
        send(&mut ws, json!({"type":partial,"text":"今","stash":"甜"})).await;
        display(&events, &mut state, "今甜", 0).await;
        assert!(state.shows_stream_horizon());
        send(&mut ws, json!({"type":done,"transcript":"今天。"})).await;
        display(&events, &mut state, "今天。", 3).await;
        send(&mut ws, json!({"type":partial,"text":"今天。下雨了"})).await;
        display(&events, &mut state, "今天。下雨了", 3).await;
        send(&mut ws, json!({"type":partial,"text":"晴"})).await;
        display(&events, &mut state, "今天。晴", 3).await;
        assert!(events.is_empty());
        audio.append(&[9; 480]).unwrap();
        audio.finish(1, &bus).unwrap();
        assert!(matches!(
            events.recv().await,
            Ok(Event::StreamClosed(1, 110))
        ));
        let chunk = read(&mut ws).await;
        assert_eq!(
            STANDARD.decode(chunk["audio"].as_str().unwrap()).unwrap(),
            [9, 0].repeat(160)
        );
        assert_eq!(read(&mut ws).await["type"], "session.finish");
        send(&mut ws, json!({"type":done,"transcript":"晴天！"})).await;
        display(&events, &mut state, "今天。晴天！", 6).await;
        send(
            &mut ws,
            json!({"type":"session.finished","transcript":"今天。晴天！"}),
        )
        .await;
        assert!(matches!(events.recv().await, Ok(Event::StreamDone(1, s)) if s == "今天。晴天！"));
        assert!(events.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn disconnect_after_partial_and_empty_session_never_deliver_text() {
    timeout(Duration::from_secs(5), async {
        let (bus, events) = async_channel::unbounded();
        let (session, audio, mut ws) = open(&bus, 1).await;
        send(&mut ws, json!({
            "type":"conversation.item.input_audio_transcription.text",
            "text":"还没说完"
        })).await;
        assert!(matches!(events.recv().await, Ok(Event::Transcript(1, t)) if !t.is_final));
        drop(ws);
        assert!(matches!(events.recv().await, Ok(Event::Failed(1, _))));
        drop((session, audio));

        let (_live, audio, mut ws) = open(&bus, 2).await;
        audio.finish(2, &bus).unwrap();
        assert!(matches!(events.recv().await, Ok(Event::StreamClosed(2, _))));
        assert_eq!(read(&mut ws).await["type"], "session.finish");
        send(&mut ws, json!({"type":"session.finished"})).await;
        assert!(matches!(events.recv().await, Ok(Event::Failed(2, msg)) if msg.contains("没有检测到语音")));
        assert!(events.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rejection_during_capture_cancel_during_finalization_and_retry() {
    timeout(Duration::from_secs(5), async {
        let (bus, events) = async_channel::unbounded();
        let (session, audio, mut ws) = open(&bus, 1).await;
        send(
            &mut ws,
            json!({"type":"error","error":{"message":"401 Unauthorized synthetic-asr"}}),
        )
        .await;
        // The microphone has not closed yet. The server failure must wake the writer.
        let Event::Failed(1, reason) = events.recv().await.unwrap() else {
            panic!("expected error")
        };
        assert!(!reason.contains("synthetic-asr"));
        drop((session, audio));

        let (session, audio, mut ws) = open(&bus, 2).await;
        audio.finish(2, &bus).unwrap();
        assert!(matches!(events.recv().await, Ok(Event::StreamClosed(2, _))));
        assert_eq!(read(&mut ws).await["type"], "session.finish");
        drop(session);
        assert!(!matches!(ws.next().await, Some(Ok(Message::Text(_)))));

        let (_live, audio, mut ws) = open(&bus, 3).await;
        audio.finish(3, &bus).unwrap();
        assert!(matches!(events.recv().await, Ok(Event::StreamClosed(3, _))));
        assert_eq!(read(&mut ws).await["type"], "session.finish");
        send(
            &mut ws,
            json!({"type":"session.finished","transcript":"重试"}),
        )
        .await;
        assert!(matches!(events.recv().await, Ok(Event::Transcript(3, _))));
        assert!(matches!(events.recv().await, Ok(Event::StreamDone(3, s)) if s == "重试"));
        assert!(events.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn settings_sample_sends_only_the_fixed_ogg_and_returns_the_transcript() {
    timeout(Duration::from_secs(6),async{
        let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config=QwenRealtimeConfig{
            qwen_ws_url:format!("ws://{}/api-ws/v1/realtime",listener.local_addr().unwrap()),
            qwen_api_key:"synthetic-asr".into(),
            qwen_language:"en".into(),
            qwen_model:MODEL.into(),
            hotwords:vec![],
            enable_diagnostics:false,
        };
        let test=tokio::spawn(sample::stream(config));
        let mut ws=accept_async(listener.accept().await.unwrap().0).await.unwrap();
        let session=read(&mut ws).await;
        assert_eq!(session["session"]["input_audio_transcription"]["language"],"en");
        let mut bytes=0;
        loop{
            let chunk=read(&mut ws).await;
            if chunk["type"]=="session.finish"{break;}
            assert_eq!(chunk["type"],"input_audio_buffer.append");
            bytes+=STANDARD.decode(chunk["audio"].as_str().unwrap()).unwrap().len();
        }
        assert_eq!(bytes,(184906usize-312).div_ceil(3)*2);
        send(&mut ws,json!({"type":"conversation.item.input_audio_transcription.completed","transcript":"Sample"})).await;
        send(&mut ws,json!({"type":"session.finished","transcript":"Sample"})).await;
        assert_eq!(test.await.unwrap().unwrap(),"Sample");
    }).await.unwrap();
}
