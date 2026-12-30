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

async fn open(bus: &Bus, id: u64, refine: bool) -> (Live, Feed, Peer) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (tx, jobs) = crossbeam_channel::unbounded();
    let (live, request) = begin(
        tx,
        Route::Qwen(if refine { Mode::Refine } else { Mode::Realtime }),
    );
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
    tokio::spawn(connection.run(bus.clone(), Realtime::Legacy(config)));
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
async fn message_uses_inference_frames_and_commits_only_confirmed_speech() {
    timeout(Duration::from_secs(5),async{
        let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model="qwen-audio-3.1-asr-flash-message";
        let mut settings=AppSettings::default();
        let draft=Qwen{workspace:"fixture-space".into(),key:"fixture".into(),options:Options{
            model:model.into(),native_polish:true,heartbeat:true,silence:900,..Default::default()
        },..Default::default()};
        select(&mut settings,Some(draft)).unwrap();
        let mut config=Realtime::new(&settings,None);
        let Realtime::Inference(ref mut client,_)=config else{panic!()};
        assert_eq!(client.fixture_endpoint().as_deref().unwrap(),"wss://fixture-space.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference");
        *client.fixture_endpoint()=Ok(format!("ws://{}/api-ws/v1/inference",listener.local_addr().unwrap()));
        let (bus,events)=async_channel::unbounded();
        let (tx,jobs)=crossbeam_channel::unbounded();
        let (_live,request)=begin(tx,Route::Qwen(Mode::Realtime));
        let mut audio=request.open(1,16000).unwrap();
        let Job::Stream(connection)=jobs.try_recv().unwrap()else{panic!()};
        tokio::spawn(connection.run(bus.clone(),config));
        audio.append(&[7;1600]).unwrap();
        let mut ws=accept_async(listener.accept().await.unwrap().0).await.unwrap();
        let run=read(&mut ws).await;
        assert_eq!(run["header"]["action"],"run-task");
        assert_eq!(run["payload"]["model"],model);
        let params=&run["payload"]["parameters"];
        assert_eq!(params["disfluency_removal_enabled"],true);
        assert_eq!(params["max_sentence_silence"],900);
        assert_eq!(params["heartbeat"],true);
        send(&mut ws,json!({"header":{"event":"task-started"}})).await;
        assert_eq!(ws.next().await.unwrap().unwrap().into_data(),[7,0].repeat(1600));
        audio.finish(1, &bus, None).unwrap();
        assert!(matches!(events.recv().await,Ok(Event::StreamClosed(1,100,None, _))));
        assert_eq!(read(&mut ws).await["header"]["action"],"finish-task");
        for (id,text,end) in [(1,"已确认",true),(2,"预览",false)]{
            send(&mut ws,json!({"header":{"event":"result-generated"},"payload":{"output":{"sentence":{"sentence_id":id,"text":text,"sentence_end":end}}}})).await;
        }
        send(&mut ws,json!({"header":{"event":"task-finished"}})).await;
        let mut hud=HudSharedState::new();
        display(&events,&mut hud,"已确认",3).await;
        display(&events,&mut hud,"已确认预览",3).await;
        display(&events,&mut hud,"已确认",3).await;
        assert!(matches!(events.recv().await,Ok(Event::StreamDone(1,s,m))if s=="已确认"&&m==format!("Qwen / {model}")));
    }).await.unwrap();
}

#[tokio::test]
async fn interim_revisions_continue_after_one_sentence_and_release_flushes_the_tail() {
    timeout(Duration::from_secs(5), async {
        let (bus, events) = async_channel::unbounded();
        let (_live, mut audio, mut ws) = open(&bus, 1, false).await;
        let mut state = HudSharedState::new();
        state.mode = HudMode::PushToTalk;
        let partial = "conversation.item.input_audio_transcription.text";
        let done = "conversation.item.input_audio_transcription.completed";
        send(&mut ws, json!({"type":partial,"text":"今","stash":"甜"})).await;
        display(&events, &mut state, "今甜", 1).await;
        assert!(state.shows_stream_horizon());
        send(&mut ws, json!({"type":done,"transcript":"今天。"})).await;
        display(&events, &mut state, "今天。", 3).await;
        send(&mut ws, json!({"type":partial,"text":"今天。下雨了"})).await;
        display(&events, &mut state, "今天。下雨了", 3).await;
        send(&mut ws, json!({"type":partial,"text":"晴"})).await;
        display(&events, &mut state, "今天。晴", 3).await;
        assert!(events.is_empty());
        audio.append(&[9; 480]).unwrap();
        audio.finish(1, &bus, None).unwrap();
        assert!(matches!(
            events.recv().await,
            Ok(Event::StreamClosed(1, 110, None, _))
        ));
        let chunk = read(&mut ws).await;
        assert_eq!(
            STANDARD.decode(chunk["audio"].as_str().unwrap()).unwrap(),
            [9, 0].repeat(160)
        );
        assert_eq!(read(&mut ws).await["type"], "session.finish");
        send(&mut ws, json!({"type":done,"transcript":"晴天！"})).await;
        display(&events, &mut state, "今天。晴天！", 6).await;
        // A trailing hypothesis must not erase or extend confirmed speech.
        send(&mut ws, json!({"type":partial,"text":"噪声"})).await;
        display(&events, &mut state, "今天。晴天！噪声", 6).await;
        send(
            &mut ws,
            json!({"type":"session.finished","transcript":"今天。晴天！"}),
        )
        .await;
        assert!(
            matches!(events.recv().await, Ok(Event::StreamDone(1, s,_)) if s == "今天。晴天！")
        );
        assert!(events.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn realtime_marks_item_prefixes_and_keeps_repeated_sentences() {
    timeout(Duration::from_secs(5), async {
        let (bus, events) = async_channel::unbounded();
        let (_live, audio, mut ws) = open(&bus, 1, false).await;
        let mut hud = HudSharedState::new();
        let partial = "conversation.item.input_audio_transcription.text";
        let done = "conversation.item.input_audio_transcription.completed";
        let first = json!({"type":done,"item_id":"a","transcript":"好。"});
        send(&mut ws, first.clone()).await;
        display(&events, &mut hud, "好。", 2).await;
        send(&mut ws, first).await;
        send(
            &mut ws,
            json!({"type":partial,"item_id":"a","stash":"迟到"}),
        )
        .await;
        send(
            &mut ws,
            json!({"type":done,"item_id":"b","transcript":"好。"}),
        )
        .await;
        display(&events, &mut hud, "好。好。", 4).await;
        for (text, stash, count) in [("API ", "Key", 8), ("API Key", "", 11)] {
            send(
                &mut ws,
                json!({"type":partial,"item_id":"c","text":text,"stash":stash}),
            )
            .await;
            display(&events, &mut hud, "好。好。API Key", count).await;
        }
        audio.finish(1, &bus, None).unwrap();
        assert!(matches!(
            events.recv().await,
            Ok(Event::StreamClosed(1, _, None, _))
        ));
        assert_eq!(read(&mut ws).await["type"], "session.finish");
        send(
            &mut ws,
            json!({"type":done,"item_id":"c","transcript":"API Key。"}),
        )
        .await;
        send(&mut ws, json!({"type":"session.finished"})).await;
        display(&events, &mut hud, "好。好。API Key。", 12).await;
        assert!(
            matches!(events.recv().await, Ok(Event::StreamDone(1, t,_)) if t == "好。好。API Key。")
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn releasing_before_a_disconnect_never_promotes_a_draft() {
    timeout(Duration::from_secs(5), async {
        let (bus, events) = async_channel::unbounded();
        let (_live, audio, mut ws) = open(&bus, 1, false).await;
        send(
            &mut ws,
            json!({"type":"conversation.item.input_audio_transcription.text",
            "item_id":"a","text":"开头","stash":"草稿"}),
        )
        .await;
        display(&events, &mut HudSharedState::new(), "开头草稿", 2).await;
        audio.finish(1, &bus, None).unwrap();
        assert!(matches!(
            events.recv().await,
            Ok(Event::StreamClosed(1, _, None, _))
        ));
        assert_eq!(read(&mut ws).await["type"], "session.finish");
        ws.close(None).await.unwrap();
        assert!(matches!(events.recv().await, Ok(Event::Failed(1, _))));
        assert!(events.is_empty());
    })
    .await
    .unwrap();
}

// The original mock owns a process-wide WebSocket override. Run this case alone.
#[tokio::test]
#[ignore = "isolated Soniox loopback with the real finalization timeout"]
async fn soniox_faults_never_commit_a_partial_and_allow_the_next_session() {
    use voicex_desktop::services::asr_debug_service::{AsrDebugService, SonioxMockScenario::*};
    let mock = AsrDebugService::default();
    mock.install_global();
    let settings = AppSettings {
        asr_provider_type: "soniox".into(),
        soniox_api_key: "synthetic".into(),
        ..Default::default()
    };
    let route = Preferences::from(&settings).route;
    let (bus, events) = async_channel::unbounded();
    for scenario in [
        ServerError401,
        ServerError429,
        ServerError502,
        CloseAfterHandshake,
        CloseAfterFirstAudio,
        PartialThenClose,
        StallFinalizing,
        HappyPath,
    ] {
        let status = mock.start_soniox_mock_server(scenario).await.unwrap();
        let url = AsrDebugService::soniox_ws_override().unwrap();
        assert!(url.starts_with("ws://127.0.0.1:") && status.mock_url.as_ref() == Some(&url));
        let config = Realtime::new(&settings, None);
        assert_eq!(config.provider(), AsrProviderType::Soniox);
        let (jobs, rx) = crossbeam_channel::unbounded();
        let (_live, start) = begin(jobs, route);
        let mut feed = start.open(1, 16000).unwrap();
        let Job::Stream(connection) = rx.try_recv().unwrap() else {
            panic!()
        };
        feed.append(&[7; 3200]).unwrap();
        feed.finish(1, &bus, None).unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::StreamClosed(1, 200, None, _))
        ));
        timeout(Duration::from_secs(22), connection.run(bus.clone(), config))
            .await
            .expect("Soniox session stalled");
        mock.stop_mock_server().await.unwrap();
        let mut partial = false;
        loop {
            match events.try_recv().unwrap() {
                Event::Transcript(1, t) if !t.is_final => partial = true,
                Event::Transcript(1, _) if scenario == HappyPath => {}
                Event::StreamDone(1, text, _) if scenario == HappyPath && !text.is_empty() => break,
                Event::Failed(1, _) if scenario != HappyPath => break,
                _ => panic!("unexpected Soniox output for {scenario:?}"),
            }
        }
        if scenario == PartialThenClose {
            assert!(partial);
        }
        assert!(events.is_empty());
    }
}

#[tokio::test]
async fn disconnect_after_partial_and_empty_session_never_deliver_text() {
    timeout(Duration::from_secs(5), async {
        let (bus, events) = async_channel::unbounded();
        let (session, audio, mut ws) = open(&bus, 1,false).await;
        send(&mut ws, json!({
            "type":"conversation.item.input_audio_transcription.text",
            "text":"还没说完"
        })).await;
        assert!(matches!(events.recv().await, Ok(Event::Transcript(1, t)) if !t.is_final));
        drop(ws);
        assert!(matches!(events.recv().await, Ok(Event::Failed(1, _))));
        drop((session, audio));

        let (_live, audio, mut ws) = open(&bus, 2,false).await;
        audio.finish(2, &bus, None).unwrap();
        assert!(matches!(events.recv().await, Ok(Event::StreamClosed(2, _,None, _))));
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
        let (session, audio, mut ws) = open(&bus, 1, false).await;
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

        let (session, audio, mut ws) = open(&bus, 2, false).await;
        audio.finish(2, &bus, None).unwrap();
        assert!(matches!(
            events.recv().await,
            Ok(Event::StreamClosed(2, _, None, _))
        ));
        assert_eq!(read(&mut ws).await["type"], "session.finish");
        drop(session);
        assert!(!matches!(ws.next().await, Some(Ok(Message::Text(_)))));

        let (_live, audio, mut ws) = open(&bus, 3, false).await;
        audio.finish(3, &bus, None).unwrap();
        assert!(matches!(
            events.recv().await,
            Ok(Event::StreamClosed(3, _, None, _))
        ));
        assert_eq!(read(&mut ws).await["type"], "session.finish");
        send(
            &mut ws,
            json!({"type":"session.finished","transcript":"重试"}),
        )
        .await;
        assert!(matches!(events.recv().await, Ok(Event::Transcript(3, _))));
        assert!(matches!(events.recv().await, Ok(Event::StreamDone(3, s,_)) if s == "重试"));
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
        let test=tokio::spawn(sample::stream(Realtime::Legacy(config)));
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

#[allow(dead_code)]
#[path = "../../tests/support/llm.rs"]
mod http;

async fn batch_server() -> (TcpListener, qwen_batch::QwenBatchConfig) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = qwen_batch::QwenBatchConfig {
        qwen_ws_url: format!("ws://{}/api-ws/v1/realtime", listener.local_addr().unwrap()),
        qwen_api_key: "fixture-key".into(),
        // The loopback peer implements the legacy chat completions API.
        qwen_batch_model: "qwen3-asr-flash".into(),
        qwen_language: "zh".into(),
        ..Default::default()
    };
    (listener, config)
}

fn archived_audio(
    dir: &std::path::Path,
    route: Route,
    audio: &Audio,
) -> (
    Option<crate::audio::archive::SealedOpus>,
    crate::audio::archive::Pending,
) {
    let (mut request, pending) = crate::audio::archive::pair(dir.canonicalize().unwrap());
    request.share_for_batch = route.uploads_opus();
    let (rate, samples) = audio.pcm16();
    let mut writer = request.start(rate);
    writer.append(samples);
    (writer.finish(), pending)
}

async fn batch_request(
    recording: batch::Recording,
    realtime: Option<&str>,
    status: u16,
    response: &str,
) -> (Event, Vec<u8>) {
    let (listener, config) = batch_server().await;
    let route = Route::Qwen(if realtime.is_some() {
        Mode::Refine
    } else {
        Mode::Batch
    });
    let batch::Recording { audio, opus } = recording;
    let prefix = if opus.is_some() {
        "data:audio/ogg;base64,"
    } else {
        "data:audio/wav;base64,"
    };
    let req = batch::Request {
        route,
        id: 7,
        audio,
        opus,
        realtime: realtime.map(str::to_owned),
        cancel: Default::default(),
    };
    let request = tokio::spawn(req.run(config, MODEL.into()));
    let peer = listener.accept().await.unwrap().0;
    let mut peer = peer.into_std().unwrap();
    peer.set_nonblocking(false).unwrap();
    let response = json!({"choices":[{"message":{"content":response}}]});
    let bytes = tokio::task::spawn_blocking(move || {
        let (path, body) = http::request(&mut peer);
        assert!(path.starts_with("POST /compatible-mode/v1/chat/completions "));
        assert_eq!(body["model"], "qwen3-asr-flash");
        assert_eq!(body["asr_options"]["language"], "zh");
        let uri = body["messages"][0]["content"][0]["input_audio"]["data"]
            .as_str()
            .unwrap();
        let bytes = STANDARD.decode(uri.strip_prefix(prefix).unwrap()).unwrap();
        http::reply(&mut peer, status, response);
        bytes
    })
    .await
    .unwrap();
    (request.await.unwrap().unwrap(), bytes)
}

#[tokio::test]
async fn refine_after_stream_finish_posts_one_full_opus_including_tail() {
    timeout(Duration::from_secs(5), async {
        let (bus, events) = async_channel::unbounded();
        let (mut live, mut feed, mut ws) = open(&bus, 1, true).await;
        feed.append(&[9; 480]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (opus, pending) = archived_audio(
            dir.path(),
            Route::Qwen(Mode::Refine),
            feed.recording.as_ref().unwrap(),
        );
        feed.finish(1, &bus, opus).unwrap();
        let Event::StreamClosed(1, 110, recording, _) = events.recv().await.unwrap() else {
            panic!()
        };
        live.closed = Some((110, recording));
        assert!(live.completed().is_none());
        assert_eq!(read(&mut ws).await["type"], "input_audio_buffer.append");
        assert_eq!(read(&mut ws).await["type"], "session.finish");
        send(
            &mut ws,
            json!({"type":"session.finished","transcript":"实时稿"}),
        )
        .await;
        assert!(matches!(events.recv().await, Ok(Event::Transcript(1, _))));
        let Event::StreamDone(1, text, model) = events.recv().await.unwrap() else {
            panic!()
        };
        live.done = Some((text, model));
        let Some((110, Some(recording), text, _)) = live.completed() else {
            panic!()
        };
        let (event, ogg) = batch_request(recording, Some(&text), 200, " 精修稿 ").await;
        let mut row = voicex_core::local_asr::dictation_record("test".into(), 110, "qwen".into());
        pending.attach(&mut row).unwrap();
        assert_eq!(ogg, std::fs::read(row.audio_path.unwrap()).unwrap());
        let pcm = crate::ogg_decoder::decode_ogg_opus(
            std::io::Cursor::new(ogg),
            opusic_c::SampleRate::Hz48000,
            || false,
        )
        .unwrap();
        assert_eq!(pcm.len(), (4800 + 480) * 2);
        let Event::BatchDone(7, result) = event else {
            panic!()
        };
        assert_eq!(result.text, "精修稿");
        assert_eq!(result.duration_ms, 110);
        assert_eq!(
            result.model,
            "Qwen / qwen3-asr-flash-realtime + batch refine(qwen3-asr-flash)"
        );
        assert_eq!(result.notice, None);
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn batch_and_refine_distinguish_empty_results_and_service_failures() {
    timeout(Duration::from_secs(6),async{
        let audio=||{
            let mut audio=Audio::new(16_000).unwrap();
            audio.append(&[3;1600]).unwrap();
            batch::Recording {audio,opus:None}
        };
        for (code,body) in [(503,"fixture-key"),(200,"  ")]{
            let (event,_)=batch_request(audio(),Some("实时稿"),code,body).await;
            let Event::BatchDone(7,result)=event else {panic!()};
            assert_eq!(result.text,"实时稿");
            assert_eq!(result.model,format!("Qwen / {MODEL}"));
            assert!(result.notice.unwrap().contains("保留实时结果"));
            for previous in [None,Some("")] {
                let (event,_)=batch_request(audio(),previous,code,body).await;
                assert!(matches!(event,Event::Failed(7,reason) if !reason.contains("fixture-key")));
            }
        }
        for previous in [None,Some("")] {
            let mut recording=audio();
            let dir=tempfile::tempdir().unwrap();
            let mode=if previous.is_some() { Mode::Refine } else { Mode::Batch };
            let (opus,pending)=archived_audio(dir.path(), Route::Qwen(mode), &recording.audio);
            recording.opus=opus;
            let (event,bytes)=batch_request(recording,previous,200,"新稿").await;
            let mut row=voicex_core::local_asr::dictation_record("test".into(),100,"qwen".into());
            pending.attach(&mut row).unwrap();
            assert_eq!(bytes,std::fs::read(row.audio_path.unwrap()).unwrap());
            assert!(matches!(event,Event::BatchDone(7,result) if result.text=="新稿" && result.notice.is_none()));
        }
    }).await.unwrap()
}

#[tokio::test]
async fn escape_during_refine_aborts_http_without_delivering_realtime_text() {
    timeout(Duration::from_secs(4), async {
        let (listener, config) = batch_server().await;
        let mut audio = Audio::new(16000).unwrap();
        audio.append(&[1; 3200]).unwrap();
        let cancel = voicex_core::local_asr::Cancel::default();
        let task = tokio::spawn(
            batch::Request {
                route: Route::Qwen(Mode::Batch),
                id: 1,
                audio,
                opus: None,
                realtime: Some("实时稿".into()),
                cancel: cancel.clone(),
            }
            .run(config, MODEL.into()),
        );
        let (peer, _) = listener.accept().await.unwrap();
        peer.readable().await.unwrap();
        cancel.cancel();
        assert!(task.await.unwrap().is_none());
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn batch_settings_test_uses_the_builtin_ogg() {
    timeout(Duration::from_secs(5), async {
        let (listener, config) = batch_server().await;
        let request = tokio::spawn(sample::batch(config));
        let mut peer = listener.accept().await.unwrap().0.into_std().unwrap();
        peer.set_nonblocking(false).unwrap();
        tokio::task::spawn_blocking(move || {
            let (_, body) = http::request(&mut peer);
            let uri = body["messages"][0]["content"][0]["input_audio"]["data"]
                .as_str()
                .unwrap();
            assert_eq!(
                STANDARD
                    .decode(uri.strip_prefix("data:audio/ogg;base64,").unwrap())
                    .unwrap(),
                file_stream::PROBE_AUDIO
            );
            http::reply(
                &mut peer,
                200,
                json!({"choices":[{"message":{"content":"示例"}}]}),
            );
        })
        .await
        .unwrap();
        assert_eq!(request.await.unwrap().unwrap(), "示例");
    })
    .await
    .unwrap()
}

#[path = "loopback/volcengine.rs"]
mod volcengine_tests;

#[path = "loopback/providers.rs"]
mod providers_test;
