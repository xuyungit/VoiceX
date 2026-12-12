//! Exercise the real batch/retranscribe and history paths with an isolated DB.
use super::*;
use crate::asr::AsrProviderType;
use crate::commands::retranscribe::{re_transcribe, ReTranscribeRequest};
use crate::commands::settings::{AppSettings, ReplacementRule};
use crate::storage::{get_settings_cached, save_settings};
use std::io::{Read, Write};
use std::path::Path;

#[test]
fn short_batch_recordings_and_diagnostics_survive_failure() {
    if let Some(directory) =
        isolated_database("short_batch_recordings_and_diagnostics_survive_failure")
    {
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(run_regressions(&directory));
    }
}

fn isolated_database(test: &str) -> Option<std::path::PathBuf> {
    const CHILD: &str = "VOICEX_ASR_REGRESSION_DIR";
    if let Some(directory) = std::env::var_os(CHILD) {
        return Some(directory.into());
    }
    // DB is a process-wide OnceLock. A subprocess prevents this test's settings
    // from contaminating other tests and never opens the user's database.
    let directory = std::env::temp_dir().join(format!("voicex-asr-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&directory).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("session::asr_regression_tests::{test}"),
            "--nocapture",
        ])
        .env(CHILD, &directory)
        .env("RUST_LOG", "warn")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .output()
        .unwrap();
    std::fs::remove_dir_all(directory).unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed;"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    None
}

#[tokio::test]
async fn segment_finals_submit_one_complete_dictation() {
    let Some(directory) = isolated_database("segment_finals_submit_one_complete_dictation") else {
        return;
    };
    crate::storage::init_database(&directory.join("history.db")).unwrap();
    for (index, correct, refine) in [(1, false, false), (2, true, false), (3, false, true)] {
        let mut settings = AppSettings {
            asr_provider_type: "google".into(),
            enable_llm_correction: correct,
            remove_trailing_punctuation: false,
            ..Default::default()
        };
        let server = if correct {
            let (url, server) = mock_post(
                "200 OK",
                r#"{"choices":[{"message":{"role":"assistant","content":"完整的纠错结果"},"finish_reason":"stop"}]}"#,
                |request| {
                    assert!(request.starts_with(b"POST /v1/chat/completions "));
                    assert!(String::from_utf8_lossy(request).contains("第一段和第二段"));
                },
            );
            settings.llm_provider_type = "openai".into();
            settings.llm_openai_api_key = "test-only".into();
            settings.llm_openai_base_url = url;
            Some(server)
        } else if refine {
            // Empty refinement is a failure. Keep the entire realtime result.
            let (url, server) = mock_transcription("200 OK", r#"{"text":""}"#);
            settings.asr_provider_type = "openai".into();
            settings.openai_asr_api_key = "test-only".into();
            settings.openai_asr_base_url = url;
            settings.openai_asr_mode = "realtime".into();
            settings.openai_asr_post_recording_refine = "batch_refine".into();
            settings.openai_asr_refine_model = "whisper-1".into();
            Some(server)
        } else {
            None
        };
        let path = directory.join(format!("dictation-{index}.wav"));
        write_wav(&path, 900);
        let controller = SessionController::default();
        let (tx, mut rx) = unbounded_channel();
        controller.attach_sender(tx);
        let audio_epoch = controller.next_audio_epoch();
        let mut state = AppState::new();
        state.handle_hotkey_pressed();
        state.bind_dictation(Arc::new(settings));
        controller.handle_audio_started_state(&mut state, 16_000, 1, None);
        let segment = |text: &str| SessionMessage::AsrEvent {
            audio_epoch,
            event: crate::asr::AsrEvent::committed(text.into()),
        };
        let end = || SessionMessage::AsrStreamFinished {
            audio_epoch,
            error: None,
        };
        if correct {
            controller.handle_message(&mut state, segment("第一段"));
        }
        state.transition_to_finalizing();
        controller.handle_audio_stopped_state(&mut state, Some(path.clone()), None, Some(900));
        if !correct {
            controller.handle_message(&mut state, segment("第一段"));
        }
        assert_eq!(state.transcript_text, "第一段");
        assert!(
            !state.injection_in_progress,
            "first segment submitted before stream end"
        );
        controller.handle_message(&mut state, segment("第一段和第二段"));
        assert!(
            !state.is_correcting
                && !state.injection_in_progress
                && !state.asr_refinement_in_progress
        );
        assert!(controller.asr_final_timeout.lock().unwrap().is_some());
        controller.handle_message(&mut state, end());
        assert!(controller.asr_final_timeout.lock().unwrap().is_none());

        let expected = if correct {
            "完整的纠错结果"
        } else {
            "第一段和第二段"
        };
        if correct || refine {
            // Slow receipt: late events cannot cancel the correction or refinement.
            controller.handle_message(&mut state, segment("迟到的结果"));
            controller.handle_message(&mut state, end());
            assert_eq!(state.session_final_text, "第一段和第二段");
        }
        loop {
            let mut msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap();
            if let SessionMessage::InjectDone {
                text,
                llm_invoked,
                outcome,
                ..
            } = &mut msg
            {
                assert_eq!(text, expected);
                assert_eq!(*llm_invoked, correct);
                assert_eq!(*outcome, InjectionOutcome::NotAttempted);
                *outcome = InjectionOutcome::Dispatched;
                controller.handle_message(&mut state, msg);
                break;
            }
            controller.handle_message(&mut state, msg);
        }
        if let Some(server) = server {
            server.join().unwrap();
        }
        if refine {
            assert!(state.terminal_error_message.is_some());
            controller.on_error_display_done_state(&mut state);
        }
        assert_eq!(state.session_state, HotkeySessionState::Idle);
        // Fast receipt: the completed session must stay closed.
        controller.handle_message(&mut state, segment("迟到的结果"));
        controller.handle_message(&mut state, end());
        let rows = wait_for_history(index).await;
        assert_eq!(rows.len(), index);
        let row = rows
            .iter()
            .find(|row| row.audio_path.as_deref() == path.to_str())
            .unwrap();
        assert_eq!(row.text, expected);
        assert_eq!(row.llm_invoked, correct);
        assert_eq!(controller.injection_epoch.load(Ordering::SeqCst), 1);
        assert!(rx.try_recv().is_err());
    }
}

#[tokio::test]
async fn final_timeout_keeps_audio_and_draft_out_of_successful_history() {
    let Some(directory) =
        isolated_database("final_timeout_keeps_audio_and_draft_out_of_successful_history")
    else {
        return;
    };
    crate::storage::init_database(&directory.join("history.db")).unwrap();
    let controller = SessionController::default();
    let (tx, mut rx) = unbounded_channel();
    controller.attach_sender(tx);
    let audio_epoch = controller.next_audio_epoch();
    let mut state = AppState::new();
    state.handle_hotkey_pressed();
    state.bind_dictation(Arc::new(AppSettings::default()));
    let path = directory.join("unfinished.wav");
    write_wav(&path, 750);
    state.transition_to_finalizing();
    controller.handle_audio_stopped_state(&mut state, Some(path.clone()), None, Some(750));
    for event in [
        crate::asr::AsrEvent::committed("第一句".into()),
        crate::asr::AsrEvent::interim("第一句和未完成的第二句".into(), "第一句".len()),
    ] {
        controller.handle_message(&mut state, SessionMessage::AsrEvent { audio_epoch, event });
    }
    controller.handle_message(&mut state, SessionMessage::AsrFinalTimeout { audio_epoch });
    controller.handle_message(
        &mut state,
        SessionMessage::AsrStreamFinished {
            audio_epoch,
            error: None,
        },
    );
    assert!(!state.injection_in_progress && !state.final_injected);
    assert!(state.terminal_error_message.is_some());
    assert!(state.session_audio_path.is_none());
    controller.handle_message(&mut state, SessionMessage::ErrorDisplayDone { audio_epoch });
    let rows = wait_for_history(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, "第一句和未完成的第二句");
    assert_eq!(
        rows[0].error_code,
        crate::services::history_service::HISTORY_ERROR_ASR_FAILED
    );
    assert_eq!(rows[0].audio_path.as_deref(), path.to_str());
    assert!(path.exists() && rx.try_recv().is_err());
    assert!(crate::services::history_service::HistoryService::new()
        .get_recent_history(1)
        .is_empty());
}

#[tokio::test]
async fn stopped_stream_without_complete_replay_saves_draft_before_switching_services() {
    let Some(directory) = isolated_database(
        "stopped_stream_without_complete_replay_saves_draft_before_switching_services",
    ) else {
        return;
    };
    crate::storage::init_database(&directory.join("history.db")).unwrap();
    let controller = SessionController::default();
    let mut state = AppState::new();
    let epoch = controller.next_audio_epoch();
    let path = directory.join("disconnected.wav");
    write_wav(&path, 750);
    let mut settings = AppSettings {
        asr_provider_type: "gemini".into(),
        gemini_recognition_mode: "realtime".into(),
        ..Default::default()
    };
    state.handle_hotkey_pressed();
    state.bind_dictation(Arc::new(settings.clone()));
    let record_id = state.session_record_id.unwrap();
    controller.handle_audio_started_state(&mut state, 16_000, 1, None);
    controller.handle_asr_event_state(
        &mut state,
        crate::asr::AsrEvent::interim("已听到".into(), 0),
    );
    state.transition_to_finalizing();
    controller.handle_audio_stopped_state(&mut state, Some(path.clone()), None, Some(750));
    let failure = crate::asr::AsrFailure::from_error(
        AsrProviderType::GeminiLive,
        &crate::asr::AsrError::ConnectionFailed("WebSocket disconnected".into())
            .in_phase(crate::asr::AsrPhase::Streaming),
    );
    assert!(failure.retryable);
    controller.on_asr_stream_failed_state(&mut state, failure);
    assert!(state.terminal_error_message.is_some() && !state.asr_reconnect_in_progress);
    assert!(!state.audio_capture_started && !state.is_recording);
    assert!(controller.asr_final_timeout.lock().unwrap().is_none());
    settings.asr_provider_type = "openai".into();
    save_settings(&settings).unwrap();
    controller.on_hotkey_pressed(&mut state);
    assert!(state.is_recording);
    assert_eq!(
        state.session_asr().unwrap().provider_type,
        AsrProviderType::OpenAI
    );
    controller.handle_message(
        &mut state,
        SessionMessage::AsrFinalTimeout { audio_epoch: epoch },
    );
    assert!(state.terminal_error_message.is_none());
    let rows = wait_for_history(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, record_id.to_string());
    assert_eq!(rows[0].text, "已听到");
    assert_eq!(rows[0].audio_path.as_deref(), path.to_str());
    assert!(path.exists());
    controller.handle_cancel_session_state(&mut state, CancelReason::EscapeKey);
}

#[tokio::test]
async fn stopped_replay_keeps_the_deadline_and_never_submits_an_unconfirmed_draft() {
    let Some(directory) = isolated_database(
        "stopped_replay_keeps_the_deadline_and_never_submits_an_unconfirmed_draft",
    ) else {
        return;
    };
    crate::storage::init_database(&directory.join("history.db")).unwrap();
    for (index, empty_replay) in [(1, false), (2, true)] {
        let controller = SessionController::default();
        let epoch = controller.next_audio_epoch();
        let path = directory.join(format!("replay-{index}.wav"));
        write_wav(&path, 500);
        let mut state = AppState::new();
        state.handle_hotkey_pressed();
        state.bind_dictation(Arc::new(AppSettings {
            asr_provider_type: "gemini".into(),
            gemini_recognition_mode: "realtime".into(),
            ..Default::default()
        }));
        let bridge = AsrAudioBridge::default();
        bridge.push_chunk(vec![0; 16_000]);
        bridge.close();
        *controller.asr_audio_bridge.lock().unwrap() = Some(bridge);
        controller.handle_asr_event_state(
            &mut state,
            crate::asr::AsrEvent::interim("未定稿".into(), 0),
        );
        state.transition_to_finalizing();
        controller.handle_audio_stopped_state(&mut state, Some(path.clone()), None, Some(500));
        let failure = crate::asr::AsrFailure::from_error(
            AsrProviderType::GeminiLive,
            &crate::asr::AsrError::ConnectionFailed("WebSocket disconnected".into())
                .in_phase(crate::asr::AsrPhase::Streaming),
        );
        controller.on_asr_stream_failed_state(&mut state, failure);
        assert!(state.asr_reconnect_in_progress);
        assert!(controller.asr_final_timeout.lock().unwrap().is_some());
        let end = if empty_replay {
            SessionMessage::AsrStreamFinished {
                audio_epoch: epoch,
                error: None,
            }
        } else {
            SessionMessage::AsrFinalTimeout { audio_epoch: epoch }
        };
        controller.handle_message(&mut state, end);
        controller.handle_message(
            &mut state,
            SessionMessage::RetryAsrReconnect { audio_epoch: epoch },
        );
        assert!(state.terminal_error_message.is_some() && !state.injection_in_progress);
        assert!(controller.asr_task.lock().unwrap().is_none());
        // A read can take over the HUD and cancel its timer. Never deliver
        // ErrorDisplayDone: the failed recording must already belong to history.
        let rows = wait_for_history(index).await;
        assert_eq!(rows.len(), index);
        assert!(path.exists());
        assert!(rows.iter().any(|row| row.text == "未定稿"
            && row.audio_path.as_deref() == path.to_str()
            && row.error_code == crate::services::history_service::HISTORY_ERROR_ASR_FAILED));
    }
}

#[tokio::test]
async fn cancelled_file_transcription_never_contacts_the_endpoint() {
    let Some(directory) =
        isolated_database("cancelled_file_transcription_never_contacts_the_endpoint")
    else {
        return;
    };
    let path = directory.join("cancel.wav");
    write_wav(&path, 500);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = crate::asr::AsrConfig::from(&AppSettings {
        asr_provider_type: "openai".into(),
        openai_asr_mode: "batch".into(),
        openai_asr_model: "whisper-1".into(),
        openai_asr_api_key: "test-only".into(),
        openai_asr_base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    cancel.cancel();
    for file in [path, directory.join("missing.wav")] {
        tokio::select! {
            _ = listener.accept() => panic!("cancelled request opened a connection"),
            result = crate::asr::transcribe_audio_path_detailed(&file, &mut config, cancel.clone()) => {
                assert!(result.unwrap_err().contains("取消"));
            }
        }
    }
}

#[tokio::test]
async fn escape_closes_blocked_batch_and_refinement_and_rejects_late_results() {
    use tokio::io::AsyncReadExt;
    let Some(directory) =
        isolated_database("escape_closes_blocked_batch_and_refinement_and_rejects_late_results")
    else {
        return;
    };
    crate::storage::init_database(&directory.join("history.db")).unwrap();
    for refine in [false, true] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let path = directory.join("recording.wav");
        write_wav(&path, 500);
        let controller = SessionController::default();
        let (tx, mut rx) = unbounded_channel();
        controller.attach_sender(tx);
        let audio_epoch = controller.next_audio_epoch();
        let mut state = AppState::new();
        state.handle_hotkey_pressed();
        state.bind_dictation(Arc::new(AppSettings {
            asr_provider_type: "openai".into(),
            openai_asr_api_key: "test-only".into(),
            openai_asr_base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
            openai_asr_mode: if refine { "realtime" } else { "batch" }.into(),
            openai_asr_model: if refine {
                "gpt-live-transcribe"
            } else {
                "whisper-1"
            }
            .into(),
            openai_asr_post_recording_refine: "batch_refine".into(),
            openai_asr_refine_model: "whisper-1".into(),
            ..Default::default()
        }));
        if refine {
            controller
                .handle_asr_event_state(&mut state, crate::asr::AsrEvent::committed("草稿".into()));
            state.asr_stream_finished = true;
        }
        state.transition_to_finalizing();
        controller.handle_audio_stopped_state(&mut state, Some(path.clone()), None, Some(500));
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            assert!(socket.read(&mut buf).await.unwrap() > 0);
            controller.handle_message(
                &mut state,
                SessionMessage::CancelSession(CancelReason::EscapeKey),
            );
            assert_eq!(state.session_state, HotkeySessionState::Idle);
            assert!(!path.exists());
            assert!(!controller.is_current_audio_epoch(audio_epoch));
            state.handle_hotkey_pressed();
            // Do not reply. The client must close the request without waiting for a response.
            loop {
                match socket.read(&mut buf).await {
                    Ok(0) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
                    result => {
                        result.unwrap();
                    }
                }
            }
        })
        .await
        .unwrap();
        let stale = if refine {
            SessionMessage::AsrRefinementDone {
                text: Some("旧结果".into()),
                model_name: None,
                audio_epoch,
            }
        } else {
            SessionMessage::BatchAsrDone {
                text: "旧结果".into(),
                model_name: None,
                audio_epoch,
            }
        };
        controller.handle_message(&mut state, stale);
        assert!(state.is_recording && state.transcript_text.is_empty());
        assert!(rx.try_recv().is_err());
        assert!(crate::storage::get_history(1, 0).unwrap().is_empty());
    }
}

#[tokio::test]
async fn failed_history_write_leaves_audio_and_only_notifies_its_own_session() {
    let Some(directory) =
        isolated_database("failed_history_write_leaves_audio_and_only_notifies_its_own_session")
    else {
        return;
    };
    let db = directory.join("history.db");
    crate::storage::init_database(&db).unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_insert BEFORE INSERT ON history_record
         BEGIN SELECT RAISE(ABORT, 'test write failure'); END;",
        )
        .unwrap();
    let controller = SessionController::default();
    let (tx, mut rx) = unbounded_channel();
    controller.attach_sender(tx);
    let audio_epoch = controller.next_audio_epoch();
    let path = directory.join("recoverable.wav");
    write_wav(&path, 500);
    let mut state = AppState::new();
    state.handle_hotkey_pressed();
    state.bind_dictation(Arc::new(AppSettings::default()));
    state.transition_to_finalizing();
    controller.handle_audio_stopped_state(&mut state, Some(path.clone()), None, Some(500));
    controller.handle_message(&mut state, SessionMessage::AsrFinalTimeout { audio_epoch });
    let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    controller.handle_message(&mut state, msg);
    assert!(state
        .terminal_error_message
        .as_deref()
        .unwrap()
        .contains("未能写入历史记录"));
    controller.on_error_display_done_state(&mut state);
    assert!(path.exists());
    assert!(crate::storage::get_history(1, 0).unwrap().is_empty());
    state.handle_hotkey_pressed();
    state.terminal_error_message = Some("新会话".into());
    controller.handle_message(
        &mut state,
        SessionMessage::FailedAsrHistoryWriteError { audio_epoch },
    );
    assert_eq!(state.terminal_error_message.as_deref(), Some("新会话"));
}

#[tokio::test]
async fn stale_timers_do_not_reset_or_stop_a_new_capture() {
    let Some(directory) = isolated_database("stale_timers_do_not_reset_or_stop_a_new_capture")
    else {
        return;
    };
    crate::storage::init_database(&directory.join("history.db")).unwrap();
    let controller = SessionController::default();
    let (tx, mut rx) = unbounded_channel();
    controller.attach_sender(tx);
    let mut state = AppState::new();
    let previous = controller.next_audio_epoch();
    state.handle_hotkey_pressed();
    controller.handle_message(
        &mut state,
        SessionMessage::CancelSession(CancelReason::EscapeKey),
    );
    let current = controller.next_audio_epoch();
    assert_ne!(previous, current);
    state.handle_hotkey_pressed();
    state.bind_dictation(Arc::new(AppSettings {
        asr_provider_type: "google".into(),
        enable_llm_correction: false,
        ..Default::default()
    }));
    let audio = crate::audio::AudioService::new();
    let mut handle = audio
        .start_synthetic_capture(current, &[300; 1600])
        .unwrap();
    controller.handle_audio_started_state(&mut state, handle.sample_rate, handle.channels, None);
    for message in [
        SessionMessage::FinalizeHideReady {
            audio_epoch: previous,
        },
        SessionMessage::FinalizeHideReady {
            audio_epoch: current,
        },
        SessionMessage::ErrorDisplayDone {
            audio_epoch: previous,
        },
        SessionMessage::RecordingCountdownTick {
            audio_epoch: previous,
            remaining: 1,
        },
        SessionMessage::RecordingTimeout {
            audio_epoch: previous,
        },
        SessionMessage::HoldThresholdReached {
            audio_epoch: previous,
        },
        SessionMessage::BatchAsrFailed {
            audio_epoch: previous,
            reason: "stale".into(),
        },
        SessionMessage::AsrRefinementFailed {
            audio_epoch: previous,
            reason: "stale".into(),
        },
    ] {
        controller.handle_message(&mut state, message);
    }
    assert_eq!(state.session_state, HotkeySessionState::Pending);
    assert!(state.terminal_error_message.is_none());
    controller.handle_message(
        &mut state,
        SessionMessage::HoldThresholdReached {
            audio_epoch: current,
        },
    );
    assert_eq!(state.session_state, HotkeySessionState::PushToTalk);
    assert!(
        state.is_recording
            && state.audio_capture_started
            && controller.is_current_audio_epoch(current),
        "new session lost ownership, capture service running={}",
        audio.is_running()
    );
    // The same capture still has a signal and can be stopped by its owner.
    assert!(handle
        .receiver
        .recv()
        .await
        .unwrap()
        .iter()
        .any(|&b| b != 0));
    assert!(audio.is_running());
    let summary = audio.stop_capture_for_epoch(current).unwrap().unwrap();
    assert!(!audio.is_running());
    assert_eq!(summary.duration_ms, 100);
    state.transition_to_finalizing();
    controller.handle_audio_stopped_state(&mut state, None, None, Some(summary.duration_ms));
    controller.handle_message(
        &mut state,
        SessionMessage::AsrEvent {
            audio_epoch: current,
            event: crate::asr::AsrEvent::committed("新会话".into()),
        },
    );
    controller.handle_message(
        &mut state,
        SessionMessage::AsrStreamFinished {
            audio_epoch: current,
            error: None,
        },
    );
    let mut msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let SessionMessage::InjectDone { outcome, text, .. } = &mut msg else {
        panic!("expected current receipt")
    };
    assert_eq!(text, "新会话");
    assert_eq!(*outcome, InjectionOutcome::NotAttempted);
    *outcome = InjectionOutcome::Dispatched;
    controller.handle_message(&mut state, msg);
    assert_eq!(state.session_state, HotkeySessionState::Idle);
    let rows = wait_for_history(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, "新会话");
    assert_eq!(rows[0].duration_ms, 100);
}

async fn run_regressions(directory: &Path) {
    // Use the production sink, so the assertions check persisted diagnostics.
    crate::logging::init(directory).unwrap();
    let log_path = directory.join("voicex.log");

    // Fail before opening the microphone if the session cannot be bound.
    let controller = SessionController::default();
    let mut state = AppState::new();
    controller.on_hotkey_pressed(&mut state);
    assert!(state.dictation.is_none());
    assert_eq!(controller.current_audio_epoch(), 0);
    assert!(!state.is_recording);
    assert!(state
        .terminal_error_message
        .as_deref()
        .unwrap()
        .contains("无法加载识别设置"));
    controller.on_error_display_done_state(&mut state);

    crate::storage::init_database(&directory.join("history.db")).unwrap();
    let mut settings = AppSettings::default();
    settings.asr_provider_type = "openai".into();
    settings.openai_asr_mode = "batch".into();
    settings.openai_asr_model = "whisper-1".into();
    settings.openai_asr_api_key = "private-test-credential".into();
    verify_dictation_routes(directory, &settings).await;
    let raw_body =
        r#"{"request_id":"abc413def","message":"upstream unavailable","trace":"raw-detail-xyz"}"#;
    for (index, duration_ms, status, body, expected) in [
        (1, 300, "200 OK", r#"{"text":""}"#, "未识别到有效语音"),
        (2, 700, "503 Service Unavailable", raw_body, "当前服务异常"),
    ] {
        let (endpoint, server) = mock_transcription(status, body);
        settings.openai_asr_base_url = endpoint;
        save_settings(&settings).unwrap();
        let path = directory.join(format!("short_{duration_ms}.wav"));
        write_wav(&path, duration_ms);
        let controller = SessionController::default();
        let (tx, mut rx) = unbounded_channel();
        controller.attach_sender(tx);
        let mut state = AppState::new();
        controller.next_audio_epoch();
        state.handle_hotkey_pressed();
        state.bind_dictation(get_settings_cached().unwrap());
        let mut next = settings.clone();
        if index == 1 {
            next.asr_provider_type = "transcribe-local".into();
        } else {
            next.openai_asr_mode = "realtime".into();
            next.openai_asr_base_url = "http://127.0.0.1:1/v1".into();
        }
        save_settings(&next).unwrap();
        state.transition_to_finalizing();
        // Start at the capture-complete boundary; this invokes the actual HTTP
        // client, batch completion handler, async DB writer, and cleanup.
        controller.handle_audio_stopped_state(
            &mut state,
            Some(path.clone()),
            None,
            Some(duration_ms),
        );
        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(event, SessionMessage::BatchAsrFailed { .. }));
        controller.handle_message(&mut state, event);
        server.join().unwrap();
        assert!(state
            .terminal_error_message
            .as_deref()
            .unwrap()
            .contains(expected));
        assert!(!state.final_injected && !state.is_recording);
        let record = wait_for_history(index)
            .await
            .into_iter()
            .find(|row| row.duration_ms == duration_ms as i64)
            .unwrap();
        assert_eq!(
            record.error_code,
            crate::services::history_service::HISTORY_ERROR_ASR_FAILED
        );
        assert_eq!(record.asr_model_name.as_deref(), Some("OpenAI / whisper-1"));
        assert_eq!(record.audio_path.as_deref(), path.to_str());
        assert!(record.error_message.as_deref().unwrap().contains(expected));
        assert!(!record
            .error_message
            .as_deref()
            .unwrap()
            .contains("raw-detail-xyz"));
        controller.on_error_display_done_state(&mut state);
        assert!(
            path.exists(),
            "failed recording must remain available for retry"
        );
    }

    // Local validation is visible and persists its actionable explanation.
    settings.openai_asr_api_key.clear();
    save_settings(&settings).unwrap();
    let path = directory.join("short_500.wav");
    write_wav(&path, 500);
    let controller = SessionController::default();
    let mut state = AppState::new();
    state.bind_dictation(get_settings_cached().unwrap());
    state.transition_to_finalizing();
    controller.handle_audio_stopped_state(&mut state, Some(path.clone()), None, Some(500));
    assert!(state
        .terminal_error_message
        .as_deref()
        .unwrap()
        .contains("API Key"));
    let rows = wait_for_history(3).await;
    assert!(rows
        .iter()
        .any(|row| row.duration_ms == 500
            && row.error_message.as_deref().unwrap().contains("API Key")));
    let error = re_transcribe(request(&path, "openai")).await.unwrap_err();
    assert!(error.contains("API Key"));
    controller.on_error_display_done_state(&mut state);
    assert!(path.exists());

    // A broken local OGG never reaches the network or blames provider capability.
    settings.qwen_asr_api_key = "private-test-credential".into();
    save_settings(&settings).unwrap();
    let broken = directory.join("500_test.ogg");
    std::fs::write(&broken, b"invalid ogg container").unwrap();
    let error = re_transcribe(request(&broken, "qwen")).await.unwrap_err();
    assert!(error.contains("解码"), "{error}");
    assert!(!error.contains("Qwen"));

    settings.asr_provider_type = "qwen".into();
    save_settings(&settings).unwrap();
    for (index, asr_finishes_first) in [(4, false), (5, true)] {
        let path = directory.join(format!("realtime_{index}.wav"));
        write_wav(&path, 1_000);
        let mut state = AppState::new();
        state.bind_dictation(get_settings_cached().unwrap());
        state.handle_hotkey_pressed();
        controller.handle_audio_started_state(
            &mut state,
            16_000,
            1,
            Some(path.to_string_lossy().into()),
        );
        if asr_finishes_first {
            controller.on_asr_stream_finished_state(&mut state);
            assert!(state.is_recording && state.terminal_error_message.is_none());
        }
        state.transition_to_finalizing();
        controller.handle_audio_stopped_state(&mut state, Some(path.clone()), None, Some(1_000));
        if !asr_finishes_first {
            controller.on_asr_stream_finished_state(&mut state);
        }
        assert_eq!(state.terminal_error_message.as_deref(), Some("未识别到有效语音。"));
        let rows = wait_for_history(index).await;
        assert!(rows.iter().any(|row| {
            row.error_code == crate::services::history_service::HISTORY_ERROR_ASR_FAILED
                && row.audio_path.as_deref() == path.to_str()
        }));
        controller.on_error_display_done_state(&mut state);
        assert!(path.exists());
    }

    // A realtime provider can still be producing its final text after capture stops.
    settings.asr_provider_type = "tencent".into();
    save_settings(&settings).unwrap();
    let mut state = AppState::new();
    state.bind_dictation(get_settings_cached().unwrap());
    state.handle_hotkey_pressed();
    controller.handle_asr_event_state(
        &mut state,
        crate::asr::AsrEvent::interim("识别中的文字".into(), 0),
    );
    state.transition_to_finalizing();
    controller.handle_audio_stopped_state(&mut state, None, None, Some(1_000));
    assert_eq!(state.transcript_text, "识别中的文字");
    assert!(!state.has_final_result);
    assert!(state.session_final_text.is_empty());
    assert!(!state.injection_in_progress);
    assert!(controller.asr_final_timeout.lock().unwrap().is_some());
    controller.cancel_asr_final_timeout();

    settings.asr_provider_type = "gemini".into();
    settings.gemini_recognition_mode = "realtime".into();
    settings.gemini_live_model = "gemini-4-live".into();
    save_settings(&settings).unwrap();
    for (index, audio_stops_first) in [(6, true), (7, false)] {
        let path = directory.join(format!("gemini_final_timeout_{index}.wav"));
        write_wav(&path, 1_000);
        let mut state = AppState::new();
        state.bind_dictation(get_settings_cached().unwrap());
        state.handle_hotkey_pressed();
        controller.handle_audio_started_state(
            &mut state,
            16_000,
            1,
            Some(path.to_string_lossy().into()),
        );
        controller.handle_asr_event_state(
            &mut state,
            crate::asr::AsrEvent::interim("partial words".into(), 0),
        );
        state.transition_to_finalizing();
        let audio_stopped = |state: &mut AppState| {
            controller.handle_audio_stopped_state(state, Some(path.clone()), None, Some(1_000));
        };
        if audio_stops_first {
            audio_stopped(&mut state);
        }
        let error = crate::asr::AsrError::FinalTranscriptTimeout(
            "Gemini Live final transcript timed out after activityEnd".into(),
        );
        let failure = crate::asr::AsrFailure::from_error(crate::asr::AsrProviderType::GeminiLive, &error);
        assert_eq!(failure.phase, crate::asr::AsrPhase::Finalizing);
        assert!(!failure.retryable);
        controller.on_asr_stream_failed_state(&mut state, failure);
        if !audio_stops_first {
            audio_stopped(&mut state);
        }
        controller.on_finalize_hide_ready_state(&mut state);
        assert!(state.terminal_error_message.as_deref().unwrap().contains("最终转写"));
        assert!(state.asr_stream_finished && !state.is_recording && !state.final_injected);
        assert_eq!(state.asr_reconnect_retry_count, 0);
        assert!(state.session_audio_path.is_none());
        if audio_stops_first {
            // Retry while the previous error is still visible.
            controller.on_hotkey_pressed(&mut state);
            assert!(state.is_recording);
            controller.handle_cancel_session_state(&mut state, CancelReason::EscapeKey);
        } else {
            controller.on_error_display_done_state(&mut state);
        }
        assert!(path.exists());
        assert!(wait_for_history(index).await.iter().any(|row| {
            row.error_code == crate::services::history_service::HISTORY_ERROR_ASR_FAILED
                && row.text == "partial words"
                && row.audio_path.as_deref() == path.to_str()
        }));
        assert_eq!(state.session_state, HotkeySessionState::Idle);
        state.handle_hotkey_pressed();
        assert!(state.is_recording);
    }

    settings.asr_provider_type = "tencent".into();
    // Retry the retained Gemini recording with a different provider; the
    // current text rule still applies only to the final text.
    let failed_gemini_audio = directory.join("gemini_final_timeout_7.wav");
    settings.openai_asr_api_key = "private-test-credential".into();
    let raw_text = "第一段。\n\n \t\n第二段。";
    for (remove_blank_lines, expected) in [(false, raw_text), (true, "第一段。\n第二段。")] {
        let (endpoint, server) =
            mock_transcription("200 OK", r#"{"text":"第一段。\n\n \t\n第二段。"}"#);
        settings.openai_asr_base_url = endpoint;
        settings.remove_blank_lines = remove_blank_lines;
        save_settings(&settings).unwrap();
        let result = re_transcribe(request(&failed_gemini_audio, "openai")).await.unwrap();
        server.join().unwrap();
        assert_eq!(result.asr_text, raw_text);
        assert_eq!(result.final_text, expected);
    }

    let logs = std::fs::read_to_string(log_path).unwrap();
    assert!(
        logs.contains(raw_body),
        "original server body must survive friendly mapping"
    );
    assert!(logs.contains("Database not initialized"));
    assert!(logs.contains("Re-transcribe configuration validation failed"));
    assert!(logs.contains("openai_asr_api_key"));
    assert!(logs.contains("Failed to read OGG OpusHead packet"));
    assert!(logs.contains("Batch ASR returned empty result"));
    assert!(!logs.contains("No ASR final before stop"));
    assert!(!logs.contains("private-test-credential"));
}

// The child process owns the settings cache. Exercise actual saves between
// capture and dispatch, without initializing the user's model store or devices.
async fn verify_dictation_routes(directory: &Path, cloud: &AppSettings) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut next = cloud.clone();
    next.openai_asr_base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let mut local = next.clone();
    local.asr_provider_type = "transcribe-local".into();
    local.max_recording_minutes = 7;
    local.replacement_rules.push(ReplacementRule {
        enabled: true,
        id: "test".into(),
        match_mode: "exact".into(),
        keyword: "before".into(),
        replacement: "after".into(),
    });
    verify_local_to_cloud(directory, &local, &next);
    let mut stream = next.clone();
    stream.openai_asr_mode = "realtime".into();
    stream.openai_asr_model = "gpt-live-transcribe".into();
    verify_reconnect(stream.clone(), &local).await;
    verify_refinement(directory, stream, &next).await;
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn verify_local_to_cloud(directory: &Path, local: &AppSettings, next: &AppSettings) {
    save_settings(local).unwrap();
    let controller = SessionController::default();
    let mut state = AppState::new();
    controller.on_hotkey_pressed(&mut state);
    assert_eq!(
        state.session_asr().unwrap().provider_type,
        AsrProviderType::TranscribeLocal
    );
    let path = directory.join("local.wav");
    write_wav(&path, 500);
    controller.handle_audio_started_state(&mut state, 16_000, 1, None);
    save_settings(next).unwrap();
    controller.handle_message(
        &mut state,
        SessionMessage::ApplySettings {
            input_device_uid: None,
            replacement_rules: vec![],
        },
    );
    assert_eq!(state.compiled_replacement_rules.len(), 1);
    assert_eq!(controller.effective_max_recording_minutes(&state), 7);
    state.transition_to_finalizing();
    controller.handle_audio_stopped_state(&mut state, None, Some(path.clone()), Some(500));
    // The local engine is deliberately absent. Its failure must be terminal,
    // even though a fully configured cloud endpoint is available now.
    assert!(state
        .terminal_error_message
        .as_deref()
        .unwrap()
        .contains("本地模型"));
    assert!(state
        .session_asr_model_name
        .as_deref()
        .unwrap()
        .starts_with("Local / transcribe.cpp"));
    controller.on_error_display_done_state(&mut state);
    assert!(state.dictation.is_none());
    controller.on_hotkey_pressed(&mut state);
    assert_eq!(
        state.session_asr().unwrap().provider_type,
        AsrProviderType::OpenAI
    );
    assert_eq!(
        state.session_asr().unwrap().openai_asr_base_url,
        next.openai_asr_base_url
    );
    assert!(state.compiled_replacement_rules.is_empty());
    controller.handle_cancel_session_state(&mut state, CancelReason::EscapeKey);
}

async fn verify_reconnect(mut stream: AppSettings, local: &AppSettings) {
    let mut state = AppState::new();
    // A reconnect must validate the original streaming provider, even after
    // switching to local dictation. No credential or real connection needed.
    stream.openai_asr_api_key.clear();
    save_settings(&stream).unwrap();
    let controller = SessionController::default();
    let (tx, mut rx) = unbounded_channel();
    controller.attach_sender(tx);
    state.handle_hotkey_pressed();
    state.bind_dictation(get_settings_cached().unwrap());
    controller.handle_audio_started_state(&mut state, 16_000, 1, None);
    let (_audio_tx, audio_rx) = tokio::sync::mpsc::channel(1);
    controller.start_asr_audio_bridge(audio_rx);
    save_settings(local).unwrap();
    state.asr_reconnect_in_progress = true;
    controller.on_retry_asr_reconnect_state(&mut state);
    let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap();
    let Some(SessionMessage::AsrStreamFinished {
        error: Some(error), ..
    }) = msg
    else {
        panic!("expected a configuration failure on reconnect");
    };
    assert_eq!(error.provider, AsrProviderType::OpenAI);
    assert_eq!(error.kind, crate::asr::AsrFailureKind::Config);
    controller.stop_asr_audio_bridge();
}

async fn verify_refinement(directory: &Path, mut stream: AppSettings, next: &AppSettings) {
    let mut state = AppState::new();
    let controller = SessionController::default();
    let (tx, mut rx) = unbounded_channel();
    controller.attach_sender(tx);
    // Refinement must still POST to the original endpoint with its original model.
    let (endpoint, server) = mock_transcription("200 OK", r#"{"text":"refined"}"#);
    stream.enable_llm_correction = true;
    stream.llm_provider_type = "custom".into();
    stream.openai_asr_base_url = endpoint;
    stream.openai_asr_post_recording_refine = "batch_refine".into();
    stream.openai_asr_refine_model = "whisper-1".into();
    save_settings(&stream).unwrap();
    state.handle_hotkey_pressed();
    state.bind_dictation(get_settings_cached().unwrap());
    save_settings(next).unwrap();
    let settings = &state.dictation.as_ref().unwrap().settings;
    assert!(settings.enable_llm_correction);
    assert_eq!(settings.llm_provider_type, "custom");
    let path = directory.join("refine.wav");
    write_wav(&path, 500);
    state.transition_to_finalizing();
    state.asr_stream_finished = true;
    controller.handle_audio_stopped_state(&mut state, Some(path.clone()), None, Some(500));
    let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap();
    let Some(SessionMessage::AsrRefinementDone {
        text, model_name, ..
    }) = msg
    else {
        panic!("expected refinement from the original endpoint");
    };
    assert_eq!(text.as_deref(), Some("refined"));
    assert!(model_name.unwrap().contains("whisper-1"));
    server.join().unwrap();
}

fn request(path: &Path, provider: &str) -> ReTranscribeRequest {
    ReTranscribeRequest {
        audio_path: path.to_string_lossy().into(),
        asr_provider: provider.into(),
        enable_llm: false,
        llm_provider: None,
        history_mode: None,
    }
}

async fn wait_for_history(count: usize) -> Vec<crate::storage::HistoryRecord> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let rows = crate::storage::get_history(20, 0).unwrap();
            if rows.len() >= count {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

fn write_wav(path: &Path, duration_ms: u64) {
    let data_len = duration_ms as u32 * 32; // 16 kHz, mono i16
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(&32_000u32.to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.resize(44 + data_len as usize, 0);
    std::fs::write(path, wav).unwrap();
}

fn mock_transcription(
    status: &'static str,
    body: &'static str,
) -> (String, std::thread::JoinHandle<()>) {
    mock_post(status, body, |request| {
        assert!(request.starts_with(b"POST /v1/audio/transcriptions "));
        assert!(request
            .windows(b"whisper-1".len())
            .any(|w| w == b"whisper-1"));
        assert!(
            request.windows(4).any(|w| w == b"RIFF"),
            "short recording must be uploaded"
        );
    })
}

fn mock_post(
    status: &'static str,
    body: &'static str,
    check: impl FnOnce(&[u8]) + Send + 'static,
) -> (String, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let thread = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(err)
                    if err.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(err) => panic!("no transcription request received: {err}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        loop {
            let mut buffer = [0u8; 4096];
            let n = stream.read(&mut buffer).unwrap();
            assert!(n > 0);
            request.extend_from_slice(&buffer[..n]);
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..end]).to_lowercase();
                let size: usize = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                if request.len() >= end + 4 + size {
                    break;
                }
            }
        }
        check(&request);
        write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });
    (endpoint, thread)
}
