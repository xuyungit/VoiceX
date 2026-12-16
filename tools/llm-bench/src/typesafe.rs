//! The judge. Fixed questions in TypeSafe's format, answered by TypeSafe System One (JEV) or by OpenAI's Decisions API
//! ([`Backend`]). Every distinct question is asked once, and the questions about one state go in one request, as both
//! services recommend: they are answered in parallel and the state is sent once.
//!
//! An answer is used only when it is complete: every level or option with its probability, and a confidence. Anything
//! else is a failure of the judge, reported as one, and leaves the items that waited for it unjudged.

use crate::adjudicate::{Answer, Answers, Ask, AskKind, EDIT_CREDIT, SITE_CREDIT};
use crate::decisions;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;
use tokio::task::JoinSet;

const BUILT_IN_QUESTIONS: &str = include_str!("../typesafe_questions.json");
const SEVERE_QUESTION: &str = include_str!("../severe_hallucination_rubric.json");
fn default_fidelity_question() -> Value {
    serde_json::from_str(SEVERE_QUESTION).expect("invalid embedded severe hallucination question")
}
fn default_quality_question(name: &str) -> Value {
    serde_json::from_str::<Value>(include_str!("../quality_questions.json")).unwrap()[name].clone()
}
fn default_readability() -> Value {
    default_quality_question("readability")
}
fn default_style() -> Value {
    default_quality_question("style")
}
const ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
/// Transport errors and the statuses [`Backend::retryable`] names are retried after 1, 2 and 4 seconds.
const ATTEMPTS: u32 = 4;

/// Accepts the endpoint itself, its `/v1` base, or nothing.
pub fn endpoint(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        ENDPOINT.to_string()
    } else if base.ends_with("/systemone") {
        base.to_string()
    } else {
        format!("{}/systemone", base)
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Questions {
    site: Value,
    edit: Value,
    #[serde(default = "default_fidelity_question")]
    fidelity: Value,
    #[serde(default = "default_readability")]
    readability: Value,
    #[serde(default = "default_style")]
    style: Value,
}

impl Questions {
    pub fn replace_fidelity(&mut self, question: Value) -> Result<(), String> {
        let mut all = serde_json::to_value(&*self).map_err(|e| e.to_string())?;
        all["fidelity"] = question;
        *self = Self::parse(&all.to_string())?;
        Ok(())
    }

    /// The built-in questions, or the file named by `eval.typesafe_questions`.
    pub fn load(path: Option<&str>) -> Result<Self, String> {
        match path {
            None => Self::parse(BUILT_IN_QUESTIONS).map_err(|e| format!("built-in typesafe_questions.json: {}", e)),
            Some(path) => {
                let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {}", path, e))?;
                Self::parse(&text).map_err(|e| format!("{}: {}", path, e))
            }
        }
    }

    /// The scoring code knows each question by its answers, so a questions file has to offer exactly those.
    fn parse(text: &str) -> Result<Self, String> {
        let questions: Questions = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let kind = |q: &Value| q["type"].as_str().map(str::to_string);
        for (name, question) in [
            ("site", &questions.site),
            ("readability", &questions.readability),
            ("style", &questions.style),
        ] {
            if kind(question).as_deref() != Some("score")
                || question["criteria"].as_array().map(Vec::len) != Some(SITE_CREDIT.len()) {
            return Err(format!(
                    "`{name}` must be a `score` question with {} criteria", SITE_CREDIT.len()));
            }
        }
        let edit_kinds: Vec<&str> = EDIT_CREDIT.iter().map(|(k, _)| *k).collect();
        for (name, question, options) in [("edit", &questions.edit, &edit_kinds[..]),
            (
                "fidelity",
                &questions.fidelity,
                &["faithful", "changed", "uncertain"][..],
            ),
        ] {
            let offered: Option<HashSet<&str>> = question["criteria"].as_object().map(|c| c.keys().map(String::as_str).collect());
            if kind(question).as_deref() != Some("choice") || offered != Some(options.iter().copied().collect()) {
                return Err(format!("`{}` must be a `choice` question between exactly: {}", name, options.join(", ")));
            }
        }
        Ok(questions)
    }

    fn of(&self, kind: AskKind) -> &Value {
        match kind {
            AskKind::Site => &self.site,
            AskKind::Edit => &self.edit,
            AskKind::Fidelity => &self.fidelity,
            AskKind::Readability => &self.readability,
            AskKind::Style => &self.style,
        }
    }
}

/// Which service answers the questions. Both get the same rubric and both answers pass [`read_answer`], so two runs
/// on the same outputs differ only in who judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// TypeSafe System One (JEV): `[judge] type = "typesafe"`.
    TypeSafe,
    /// OpenAI's Decisions API: `[judge] type = "openai"`.
    Decisions,
}

impl Backend {
    /// The `[judge] type` that selects it.
    pub fn from_type(provider_type: &str) -> Option<Self> {
        match provider_type {
            "typesafe" => Some(Backend::TypeSafe),
            "openai" => Some(Backend::Decisions),
            _ => None,
        }
    }

    /// What a results file calls it.
    pub fn name(self) -> &'static str {
        match self {
            Backend::TypeSafe => "typesafe",
            Backend::Decisions => "openai-decisions",
        }
    }

    pub fn endpoint(self, base_url: &str) -> String {
        match self {
            Backend::TypeSafe => endpoint(base_url),
            Backend::Decisions => decisions::endpoint(base_url),
        }
    }

    /// The questions about one state, each under its id: an ask's kind names its question.
    pub(crate) fn body(self, model: &str, state: &Value, questions: &[(&str, &Value)]) -> Result<Value, String> {
        match self {
            Backend::TypeSafe => {
                let questions: serde_json::Map<String, Value> =
                    questions.iter().map(|(id, q)| (id.to_string(), (*q).clone())).collect();
                Ok(json!({ "state": state, "model": model, "questions": questions }))
            }
            Backend::Decisions => decisions::body(model, state, questions),
        }
    }

    pub(crate) fn read(self, text: &str) -> Result<Reply, String> {
        match self {
            Backend::TypeSafe => {
                let response: Response = serde_json::from_str(text).map_err(|e| e.to_string())?;
                let answers = response.answers.into_iter().map(|(id, raw)| (id, Ok(raw))).collect();
                Ok(Reply { answers, usage: response.usage, model: response.model })
            }
            Backend::Decisions => decisions::read(text),
        }
    }

    /// Rate limits and overload, which pass; a rejected request fails the same way again.
    fn retryable(self, status: u16) -> bool {
        match self {
            Backend::TypeSafe => matches!(status, 429 | 529),
            Backend::Decisions => matches!(status, 429 | 500 | 502 | 503),
        }
    }
}

#[derive(Deserialize)]
struct Response {
    answers: HashMap<String, RawAnswer>,
    usage: Option<Usage>,
    model: Option<String>,
}

/// The answers in a response by question id (a refused question is an error), with what the service says about the call.
#[derive(Debug)]
pub(crate) struct Reply {
    pub(crate) answers: HashMap<String, Result<RawAnswer, String>>,
    pub(crate) usage: Option<Usage>,
    /// The model the service says answered: `jev-latest` comes back as the version it resolved to.
    pub(crate) model: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Usage {
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
}

/// An answer as TypeSafe gives it: options by name, levels by index. [`decisions`] reads its answers into this too.
#[derive(Debug, Deserialize)]
pub(crate) struct RawAnswer {
    pub(crate) choice: Option<String>,
    pub(crate) probabilities: Option<BTreeMap<String, f64>>,
    pub(crate) confidence: Option<f64>,
}

fn read_answer(kind: AskKind, raw: RawAnswer) -> Result<Answer, String> {
    let confidence = raw.confidence.ok_or("answer without `confidence`")?;
    let p = raw.probabilities.ok_or("answer without `probabilities`")?;
    if !confidence.is_finite()
        || !(0.0..=1.0).contains(&confidence)
        || p.values()
            .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
        || (p.values().sum::<f64>() - 1.0).abs() > 0.021
    {
        return Err("invalid judgment confidence or probability distribution".into());
    }
    let of = |option: &str| {
        p.get(option).copied().ok_or(format!("answer without a probability for `{}`", option))
    };
    if matches!(kind, AskKind::Site | AskKind::Readability | AskKind::Style) {
        return Ok(Answer::Levels { p: [of("0")?, of("1")?, of("2")?], confidence,
        });
    }
    let options: Vec<&str> = match kind {
        AskKind::Edit => EDIT_CREDIT.iter().map(|(k, _)| *k).collect(),
        _ => vec!["faithful", "changed", "uncertain"],
    };
    let choice = raw.choice.ok_or("answer without `choice`")?;
    if !options.contains(&choice.as_str()) {
        return Err(format!("answer chose `{}`, which the question does not offer", choice));
    }
    for option in &options {
        of(option)?;
    }
    Ok(Answer::Choice { choice, p, confidence,
    })
}

fn short(text: &str) -> String {
    let head: String = text.chars().take(200).collect();
    if head.len() < text.len() {
        format!("{}…", head)
    } else {
        head
    }
}

/// One request for the questions about one state; for each kind asked, its answer or why it has none.
async fn ask_group(http: Client, url: String, api_key: String, body: Value, kinds: Vec<AskKind>, backend: Backend,
) -> Result<(Vec<Result<Answer, String>>, Usage, Option<String>), String> {
    let mut attempt = 0;
    let text = loop {
        attempt += 1;
        let failure = match http.post(&url)
            .timeout(Duration::from_secs(45)).bearer_auth(&api_key).json(&body).send().await {
            Err(e) => format!("request failed: {}", e),
            Ok(response) => {
                let status = response.status();
                let text = response.text().await.map_err(|e| format!("unreadable response: {}", e))?;
                if status.is_success() {
                    break text;
                }
                let failure = format!("HTTP {}: {}", status, short(&text));
                if !backend.retryable(status.as_u16()) {
                    return Err(failure);
                }
                failure
            }
        };
        if attempt == ATTEMPTS {
            return Err(format!("{} (after {} attempts)", failure, ATTEMPTS));
        }
        tokio::time::sleep(Duration::from_secs(1 << (attempt - 1))).await;
    };
    let mut reply = backend.read(&text).map_err(|e| format!("{}: {}", e, short(&text)))?;
    let answers = kinds
        .iter()
        .map(|&kind| {
            let raw = reply.answers.remove(kind.name()).ok_or(format!("no answer to `{}`", kind.name()));
            raw.and_then(|raw| read_answer(kind, raw?)).map_err(|e| format!("{}: {}", e, short(&text)))
        })
        .collect();
    let usage = reply.usage.unwrap_or(Usage { input_tokens: 0, output_tokens: 0,
    });
    Ok((answers, usage, reply.model))
}

pub struct Judge {
    pub name: String,
    pub backend: Backend,
    pub http: Client,
    pub url: String,
    pub api_key: String,
    pub model: String,
    pub questions: Questions,
    pub concurrency: usize,
}

#[derive(Default)]
pub struct JudgeRun {
    pub answers: Answers,
    /// Questions that got no usable answer: what was asked, and what went wrong.
    pub failures: Vec<(String, String)>,
    pub distinct: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Every model the service said answered. More than one means the run was judged by mixed versions.
    pub reported_models: BTreeSet<String>,
}

impl Judge {
    /// Every question as its service will receive it: a rubric the service cannot take is a setup error, found before
    /// any provider is called.
    pub fn check(&self) -> Result<(), String> {
        for kind in [AskKind::Site, AskKind::Edit, AskKind::Fidelity, AskKind::Readability, AskKind::Style] {
            self.backend
                .body(&self.model, &Value::Null, &[(kind.name(), self.questions.of(kind))])
                .map_err(|e| format!("`{}` question: {}", kind.name(), e))?;
        }
        Ok(())
    }

    /// Asks every distinct question once, `concurrency` requests at a time; the questions about one state share a request.
    pub async fn ask_all(&self, asks: Vec<Ask>) -> JudgeRun {
        let mut seen = HashSet::new();
        let unique: Vec<Ask> = asks.into_iter().filter(|ask| seen.insert(ask.key())).collect();
        let mut run = JudgeRun { distinct: unique.len(), ..Default::default() };
        // an ask is its kind and its state, so the kinds within one state's group are distinct
        let mut groups: Vec<Vec<Ask>> = Vec::new();
        let mut by_state: HashMap<String, usize> = HashMap::new();
        for ask in unique {
            let at = *by_state.entry(ask.state.to_string()).or_insert(groups.len());
            if at == groups.len() {
                groups.push(Vec::new());
            }
            groups[at].push(ask);
        }
        println!("Judge: {} distinct questions in {} requests · concurrency {}", run.distinct, groups.len(), self.concurrency.max(1));
        let mut pending = groups.into_iter();
        let mut running = JoinSet::new();
        let mut completed = 0;
        loop {
            while running.len() < self.concurrency.max(1) {
                let Some(group) = pending.next() else { break };
                let kinds: Vec<AskKind> = group.iter().map(|ask| ask.kind).collect();
                let questions: Vec<(&str, &Value)> = kinds.iter().map(|&k| (k.name(), self.questions.of(k))).collect();
                let body = self.backend.body(&self.model, &group[0].state, &questions);
                let (http, url, api_key, backend) = (self.http.clone(), self.url.clone(), self.api_key.clone(), self.backend);
                running.spawn(async move {
                    let result = match body {
                        Ok(body) => ask_group(http, url, api_key, body, kinds, backend).await,
                        Err(e) => Err(e),
                    };
                    (group, result)
                });
            }
            let Some(joined) = running.join_next().await else { break;
            };
            let (group, result) = joined.expect("a judge call panicked");
            let before = completed;
            completed += group.len();
            match result {
                Ok((answers, usage, model)) => {
                    run.input_tokens += usage.input_tokens;
                    run.output_tokens += usage.output_tokens;
                    run.reported_models.extend(model);
                    for (ask, answer) in group.into_iter().zip(answers) {
                        match answer {
                            Ok(answer) => {
                                run.answers.insert(ask.key(), answer);
                            }
                            Err(error) => run.failures.push((ask.label, error)),
                        }
                    }
                }
                Err(error) => run.failures.extend(group.into_iter().map(|ask| (ask.label, error.clone()))),
            }
            if completed / 25 > before / 25 || completed == run.distinct {
                println!("  Judge [{}/{}] · {} failed", completed, run.distinct, run.failures.len());
            }
        }
        run
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_accepts_bare_v1_or_full_endpoint() {
        assert_eq!(endpoint(""), ENDPOINT);
        assert_eq!(endpoint("https://api.typesafe.ai/v1"), ENDPOINT);
        assert_eq!(endpoint("https://api.typesafe.ai/v1/"), ENDPOINT);
        assert_eq!(endpoint("https://api.typesafe.ai/v1/systemone"), ENDPOINT);
    }

    #[test]
    fn built_in_questions_offer_exactly_the_answers_the_scoring_knows() {
        Questions::parse(BUILT_IN_QUESTIONS).unwrap();
        let without_a_kind = BUILT_IN_QUESTIONS.replace("\"rephrases\"", "\"rewords\"");
        assert!(Questions::parse(&without_a_kind).unwrap_err().contains("`edit` must be a `choice` question"));
    }

    #[test]
    fn probe_override_keeps_other_questions_and_rejects_invalid_choices_atomically() {
        let mut questions = Questions::parse(BUILT_IN_QUESTIONS).unwrap();
        let before = serde_json::to_value(&questions).unwrap();
        let mut replacement = before["fidelity"].clone();
        replacement["instructions"]["question"] = json!("Severe hallucinations only?");
        questions.replace_fidelity(replacement).unwrap();
        assert_eq!(questions.edit, before["edit"]);
        assert_eq!(questions.site, before["site"]);
        let valid = serde_json::to_value(&questions).unwrap();
        assert!(questions
            .replace_fidelity(json!({"type": "choice", "criteria": {"ok": "ok"}}))
            .is_err());
        assert_eq!(serde_json::to_value(&questions).unwrap(), valid);
    }

    #[test]
    fn either_backend_can_ask_every_built_in_question() {
        for backend in [Backend::TypeSafe, Backend::Decisions] {
            let judge = Judge {
                name: "judge".into(),
                backend,
                http: Client::builder().no_proxy().build().unwrap(),
                url: backend.endpoint(""),
                api_key: String::new(),
                model: "model".into(),
                questions: Questions::parse(BUILT_IN_QUESTIONS).unwrap(),
                concurrency: 1,
            };
            judge.check().unwrap();
        }
        assert_eq!(Backend::from_type("openai"), Some(Backend::Decisions));
        assert_eq!(Backend::from_type("custom"), None);
    }

    fn raw(json: &str) -> RawAnswer {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn an_incomplete_answer_is_a_failure_not_a_default() {
        let levels = raw(r#"{"score": 1.4, "probabilities": {"0": 0.1, "1": 0.4, "2": 0.5}, "confidence": 0.2}"#,
        );
        assert!(matches!(read_answer(AskKind::Site, levels), Ok(Answer::Levels { p, .. }) if p == [0.1, 0.4, 0.5]));
        let no_level = raw(r#"{"probabilities": {"0": 0.1, "1": 0.9}, "confidence": 0.2}"#);
        assert!(read_answer(AskKind::Site, no_level).unwrap_err().contains("probability for `2`"));
        let malformed =
            raw(r#"{"probabilities": {"0": 0.1, "1": 0.4, "2": 0.9}, "confidence": 0.8}"#);
        assert!(read_answer(AskKind::Readability, malformed).is_err());
        let no_confidence = raw(r#"{"probabilities": {"0": 0.1, "1": 0.4, "2": 0.5}}"#);
        assert!(read_answer(AskKind::Site, no_confidence).unwrap_err().contains("confidence"));
        let unknown = raw(r#"{"choice": "fine", "probabilities": {"fine": 1.0}, "confidence": 0.9}"#);
        assert!(read_answer(AskKind::Edit, unknown).unwrap_err().contains("does not offer"));
    }
}
