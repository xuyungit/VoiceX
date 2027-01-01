//! Exercise the desktop worker, not only the transport codecs.
use super::*;
use crate::asr::providers::Engine;
use crate::polish::{self, Answer, Operation};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn request(listener: &TcpListener) -> (TcpStream, String, Vec<u8>) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut wire = Vec::new();
    while !wire.ends_with(b"\r\n\r\n") {
        wire.push(socket.read_u8().await.unwrap());
    }
    let headers = String::from_utf8(wire).unwrap().to_lowercase();
    let size = headers
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "))
        .unwrap_or("0")
        .parse()
        .unwrap();
    let mut body = vec![0; size];
    socket.read_exact(&mut body).await.unwrap();
    (socket, headers, body)
}
async fn reply(mut socket: TcpStream, code: u16, body: Value) {
    let body = body.to_string();
    let message = format!(
        "HTTP/1.1 {code} Test\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(message.as_bytes()).await.unwrap();
}
async fn fixture() -> (TcpListener, AppSettings) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut s = AppSettings::default();
    let mut p = Profile::read(Engine::OpenAI, &s);
    p.values.insert(
        "openai_asr_base_url",
        format!("http://{}/v1", listener.local_addr().unwrap()),
    );
    p.values.insert("openai_asr_api_key", "only-asr".into());
    p.apply(&mut s).unwrap();
    (listener, s)
}
#[tokio::test]
async fn openai_live_pcm_and_final_pass_use_the_selected_profile() {
    timeout(Duration::from_secs(8),async{
        let (listener,mut s)=fixture().await;
        let mut p=Profile::read(Engine::OpenAI,&s);
        p.choose("openai_asr_mode","realtime".into());
        p.choose("openai_asr_post_recording_refine","batch_refine".into());
        p.apply(&mut s).unwrap();
        let route=Preferences::from(&s).route;
        let (bus,events)=async_channel::unbounded();
        let (tx,jobs)=crossbeam_channel::unbounded();
        let (_live,start)=begin(tx,route);
        let mut audio=start.open(51,16000).unwrap();
        let Job::Stream(conn)=jobs.recv().unwrap() else {panic!()};
        conn.start(bus.clone(),Some(&s),None);
        let mut peer=accept_async(listener.accept().await.unwrap().0).await.unwrap();
        assert_eq!(read(&mut peer).await["type"],"session.update");
        send(&mut peer,json!({"type":"session.updated"})).await;
        audio.append(&[42;3200]).unwrap();
        for _ in 0..2{assert_eq!(read(&mut peer).await["type"],"input_audio_buffer.append");}
        let dir=tempfile::tempdir().unwrap();
        let (opus,pending)=archived_audio(dir.path(),route,audio.recording.as_ref().unwrap());
        audio.finish(51,&bus,opus).unwrap();
        assert_eq!(read(&mut peer).await["type"],"input_audio_buffer.commit");
        send(&mut peer,json!({"type":"input_audio_buffer.committed","item_id":"a"})).await;
        send(&mut peer,json!({"type":"conversation.item.input_audio_transcription.completed","item_id":"a","transcript":"初稿"})).await;
        let Event::StreamClosed(51,200,Some(batch::Recording {audio,opus}), _)=events.recv().await.unwrap() else {panic!()};
        assert!(matches!(events.recv().await,Ok(Event::Transcript(51,e)) if e.is_final));
        let Event::StreamDone(51,text,_)=events.recv().await.unwrap() else{panic!()};
        assert_eq!(text,"初稿");
        batch::Request{id:51,route,audio,opus,realtime:Some(text),cancel:Default::default()}.start(bus,Some(&s),None);
        let (peer,h,body)=request(&listener).await;
        assert!(h.starts_with("post /v1/audio/transcriptions "));
        assert!(h.contains("authorization: bearer only-asr"));
        assert!(String::from_utf8_lossy(&body).contains("audio/ogg"));
        let mut row=voicex_core::local_asr::dictation_record("test".into(),200,"openai".into());
        pending.attach(&mut row).unwrap();
        let saved=std::fs::read(row.audio_path.unwrap()).unwrap();
        assert!(body.windows(saved.len()).any(|w|w==saved));
        reply(peer,200,json!({"text":"最终稿"})).await;
        assert!(matches!(events.recv().await,Ok(Event::BatchDone(51,t)) if t.text=="最终稿" && t.model.contains("refine")));
        assert!(events.is_empty());
    }).await.unwrap();
}

#[tokio::test]
async fn history_retry_can_switch_from_a_rejected_stream_to_file_refinement() {
    use crate::history_task::{Action, Request};
    use voicex_core::storage::{Database, HistoryRecord};

    timeout(Duration::from_secs(5), async {
        let (listener, mut s) = fixture().await;
        s.openai_asr_mode = "realtime".into();
        s.openai_asr_post_recording_refine = "off".into();
        s.openai_asr_model = models::default_model("openaiRealtime");
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().canonicalize().unwrap()).unwrap();
        crate::audio::archive::directory(db.recordings_dir()).unwrap();
        db.save_settings(&s).unwrap();
        let mut audio = Audio::new(16_000).unwrap();
        audio.append(&[42; 1601]).unwrap();
        let (_, pending) = archived_audio(db.recordings_dir(), Preferences::from(&s).route, &audio);
        let mut row =
            HistoryRecord::failed_asr(String::new(), "assistant_raw", None, "offline".into());
        pending.attach(&mut row).unwrap();
        let saved = std::fs::read(row.audio_path.as_ref().unwrap()).unwrap();
        let id = row.id.clone();
        db.persist_record(row).unwrap();
        let retry = |asr| {
            let (reply, result) = tokio::sync::oneshot::channel();
            Request::Run {
                action: Action::Retry {
                    id: id.clone(),
                    asr,
                    llm: None,
                },
                reply,
            }
            .start(Some(&db), async_channel::unbounded().0);
            result
        };
        let options = async || {
            let (reply, rx) = tokio::sync::oneshot::channel();
            Request::Options(voicex_core::settings::services::Task::Polish, reply)
                .start(Some(&db), async_channel::unbounded().0);
            rx.await.unwrap().unwrap().asr
        };
        let result = retry(options().await.current().unwrap().clone());
        let (peer, headers, _) = request(&listener).await;
        assert!(headers.contains("upgrade: websocket"));
        reply(peer, 401, json!({})).await;
        assert!(result.await.unwrap().is_err());

        s.openai_asr_post_recording_refine = "batch_refine".into();
        s.openai_asr_model = "unused-realtime-model".into();
        s.openai_asr_refine_model = "gpt-4o-transcribe".into();
        db.save_settings(&s).unwrap();
        let menu = options().await;
        let selected = menu.current().unwrap();
        assert_eq!(selected.model, "gpt-4o-transcribe");
        let result = retry(selected.clone());
        let (peer, headers, body) = request(&listener).await;
        assert!(headers.starts_with("post /v1/audio/transcriptions "));
        assert!(headers.contains("authorization: bearer only-asr"));
        assert!(String::from_utf8_lossy(&body).contains("gpt-4o-transcribe"));
        assert!(String::from_utf8_lossy(&body).contains("audio/ogg"));
        assert!(body.windows(saved.len()).any(|w| w == saved));
        reply(peer, 200, json!({"text":"重试成功"})).await;
        assert_eq!(
            result.await.unwrap().unwrap().transcript.unwrap(),
            ("重试成功".into(), "OpenAI / gpt-4o-transcribe".into())
        );
        assert_eq!(db.get_settings().unwrap().openai_asr_mode, "realtime");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sample_uses_ogg_without_private_context_and_rejected_capture_can_retry() {
    timeout(Duration::from_secs(6), async {
        let (listener, mut s) = fixture().await;
        s.dictionary_text = "fixture-private".into();
        s.openai_asr_prompt = "fixture-private".into();
        s.enable_asr_context = true;
        let (tx, rx) = tokio::sync::oneshot::channel();
        Sample {
            change: Change::Provider(Profile::read(Engine::OpenAI, &s)),
            reply: tx,
        }
        .start(Some(&s), None);
        let (peer, _, body) = request(&listener).await;
        assert!(body.windows(4).any(|w| w == b"OggS"));
        assert!(!String::from_utf8_lossy(&body).contains("fixture-private"));
        reply(peer, 200, json!({"text":"示例"})).await;
        assert_eq!(rx.await.unwrap().unwrap(), "示例");
        let (bus, rx) = async_channel::unbounded();
        s.import_services();
        let account = s.services.bound("asr:openai").unwrap();
        let route = Preferences::from(&s).route;
        for (id, code) in [(1, 403), (2, 200)] {
            let mut audio = Audio::new(16000).unwrap();
            audio.append(&[42; 1601]).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let (opus, pending) = archived_audio(dir.path(), route, &audio);
            batch::Request {
                id,
                route,
                audio,
                opus: if id == 1 { opus } else { None },
                realtime: None,
                cancel: Default::default(),
            }
            .start(bus.clone(), Some(&s), None);
            let (peer, _, body) = request(&listener).await;
            if id == 1 {
                assert!(String::from_utf8_lossy(&body).contains("audio/ogg"));
            } else {
                assert!(body.windows(4).any(|w| w == b"RIFF"));
            }
            reply(peer, code, json!({"text":"听写"})).await;
            if code == 403 {
                assert!(matches!(rx.recv().await.unwrap(),
                    Event::ConnectionIssue((key,rev), crate::connection_check::Issue::Denied(
                        voicex_core::settings::services::Capability::Asr))
                    if key == account.id && rev == account.revision));
            }
            match rx.recv().await.unwrap() {
                Event::Failed(1, _) if id == 1 => {
                    let mut row = voicex_core::storage::HistoryRecord::failed_asr(
                        String::new(),
                        "assistant_raw",
                        None,
                        "rejected".into(),
                    );
                    pending.attach(&mut row).unwrap();
                    let saved = std::fs::read(row.audio_path.unwrap()).unwrap();
                    assert!(body.windows(saved.len()).any(|w| w == saved));
                }
                Event::BatchDone(2, t) if id == 2 => assert_eq!(t.text, "听写"),
                _ => panic!("unexpected response"),
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn model_picker_keeps_manual_ids_and_uses_native_catalogue_auth() {
    timeout(Duration::from_secs(6), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("http://{}/v1", listener.local_addr().unwrap());
        let settings = AppSettings::default();
        let dir=tempfile::tempdir().unwrap();
        let db=voicex_core::storage::Database::open(dir.path()).unwrap();
        let (jobs,updates)=crossbeam_channel::unbounded();
        let prefs = polish::Preferences::from(&settings);
        for id in [
            "volcengine",
            "qwen",
            "deepseek",
            "openai",
            "anthropic",
            "custom",
        ] {
            let mut endpoint = prefs
                .profiles
                .iter()
                .find(|p| p.endpoint.provider == id)
                .unwrap()
                .endpoint
                .clone();
            endpoint.config.api_key = "mock-only".into();
            endpoint.config.base_url = addr.clone();
            endpoint.config.model_name = "manual-id".into();
            let (tx, rx) = tokio::sync::oneshot::channel();
            polish::Request {
                operation: Operation::Models,
                endpoint: endpoint.clone(),
                reply: tx,
            }
            .start(Some(&settings),Some((&db,jobs.clone())),None);
            let (peer, h, _) = request(&listener).await;
            assert!(h.starts_with("get /v1/models"), "{id}");
            assert!(h.contains(if id == "anthropic" {
                "x-api-key: mock-only"
            } else {
                "authorization: bearer mock-only"
            }));
            reply(
                peer,
                200,
                json!({"data":[{"id":"b"},{"id":"a"},{"id":"b"}]}),
            )
            .await;
            assert!(matches!(rx.await.unwrap(),Ok(Answer::Models(ids)) if ids==["a","b"]));
            let crate::dictation::Job::CacheModels(update)=updates.try_recv().unwrap() else {panic!()};
            update.store(&db).unwrap();
            let (reply,rx)=tokio::sync::oneshot::channel();
            polish::Request { operation:Operation::Restore,endpoint:endpoint.clone(),reply }
                .start(Some(&settings),Some((&db,jobs.clone())),None);
            assert!(matches!(rx.await.unwrap(),Ok(Answer::Cached(saved)) if !saved.refresh && !saved.failed && saved.models==["a","b"]));
            assert_eq!(endpoint.config.model_name, "manual-id");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn custom_gemini_catalog_paginates_and_excludes_embedding_models() {
    timeout(Duration::from_secs(6),async{
        let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();
        let settings=AppSettings::default();
        let mut endpoint=polish::Preferences::from(&settings).profiles.into_iter().find(|p|p.endpoint.provider=="custom").unwrap().endpoint;
        endpoint.config.api_key="mock-only".into();
        endpoint.config.base_url=format!("http://{}/v1beta",listener.local_addr().unwrap());
        endpoint.config.api_mode=voicex_core::llm::LLMApiMode::Gemini;
        let (tx,rx)=tokio::sync::oneshot::channel();
        polish::Request{operation:Operation::Models,endpoint,reply:tx}.start(Some(&settings),None,None);
        let (peer,h,_)=request(&listener).await;
        assert!(h.starts_with("get /v1beta/models?pagesize=100 "));
        assert!(h.contains("x-goog-api-key: mock-only"));
        reply(peer,200,json!({"models":[{"name":"models/embedding","supportedGenerationMethods":["embedContent"]},{"name":"models/flash","supportedGenerationMethods":["generateContent"]}],"nextPageToken":"second"})).await;
        let (peer,h,_)=request(&listener).await;
        assert!(h.contains("pagetoken=second"));
        reply(peer,200,json!({"models":[{"name":"alias"}]})).await;
        assert!(matches!(rx.await.unwrap(),Ok(Answer::Models(ids)) if ids==["alias","flash"]));
    }).await.unwrap();
}
