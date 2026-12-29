//! Treat the model as a source of suggestions. The project owns all executable gates.
use crate::string;
use anyhow::{ensure, Context, Result};
use regex::Regex;
use serde_json::{json, Value};

pub fn bounded<'a>(v: &'a Value, k: &str, n: usize) -> Result<&'a str> {
    if v.get(k).is_none() {
        return Ok("");
    }
    let s = string(v, k)?;
    ensure!(s.chars().count() <= n, "Text too long");
    Ok(s.trim())
}
pub fn propose(goal: &Value, raw: &str) -> Result<Value> {
    let s = raw.trim();
    let suggestion: Value =
        serde_json::from_str(s.trim_start_matches("```json").trim_end_matches("```"))?;
    ensure!(suggestion.is_object(), "Expected definition");
    let mut question = bounded(&suggestion, "question", 240)?.to_string();
    let human = bounded(&suggestion, "human", 240)?;
    let outcome = bounded(&suggestion, "outcome", 240)?;
    let mut choices = vec![];
    if let Some(items) = suggestion.get("choices") {
        let items = items.as_array().context("Expected choices")?;
        ensure!(items.len() <= 4, "Too many choices");
        for item in items {
            let text = item.as_str().context("Invalid choice")?.trim();
            ensure!(text.chars().count() <= 120, "Invalid choice");
            if !matches!(
                text.to_lowercase().as_str(),
                "" | "recommended answer" | "alternative answer"
            ) {
                choices.push(text);
            }
        }
    }
    let mut answers = string(goal, "intent")?.to_owned();
    for turn in goal["dialogue"].as_array().context("Expected dialogue")? {
        answers.push(' ');
        answers.push_str(string(turn, "answer")?);
    }
    let mut amounts = Vec::new();
    for m in Regex::new("[0-9]+")?.find_iter(&answers) {
        let before = answers[..m.start()].chars().next_back();
        let decimal = answers[m.end()..]
            .strip_prefix('.')
            .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()));
        if !matches!(before, Some('-' | '.')) && !decimal {
            amounts.push(m.as_str().to_string());
        }
    }
    let mut missing = Vec::new();
    for (field, label) in [("unit", "unit price"), ("fee", "flat fee")] {
        let number = suggestion[field].as_u64().filter(|v| *v <= 999);
        if let Some(pos) = number.and_then(|n| amounts.iter().position(|v| *v == n.to_string())) {
            amounts.remove(pos);
        } else {
            missing.push(label)
        }
    }
    if let Some(first)=missing.first(){
        if missing.len()==1||question.is_empty()||choices.is_empty(){
            question=format!("What {first} should Parcel use (0–999)?");
            choices=vec!["5 per item","10 per item"];
        }
        if *first=="flat fee"{choices=vec!["No shipping fee (0)","A flat fee of 3 per order"];}
    }else if amounts.is_empty()&&Regex::new(r"(?i)^(what(?: is| should| would|'s)?|how much|which)\b[^?]*(?:fee|unit price|per item)\b[^?]*\??$")?.is_match(&question){
        question.clear();
    }
    let review = if human.is_empty() {
        "Confirm the proposed diff matches the requested change"
    } else {
        human
    };
    let gates = json!([
        {"kind":"deterministic","check":"linear pricing","evidence":"Exact formula for all quantities"},
        {"kind":"deterministic","check":"ZipCI","evidence":"Four independent examples on the same commit"},
        {"kind":"human","check":"Review","evidence":review}
    ]);
    if question.is_empty() {
        Ok(
            json!({"stage":"definition","question":"","choices":[],"definition":{
            "unit":suggestion["unit"],"fee":suggestion["fee"],"outcome":outcome,"gates":gates}}),
        )
    } else {
        Ok(
            json!({"stage":"clarify","question":question,"choices":choices,"definition":{"gates":gates}}),
        )
    }
}

pub fn decide(job: &Value, action: &str, answer: &str) -> Result<Value> {
    let mut goal = job["goal"].clone();
    let spec = &job["definition"];
    ensure!(goal["draft"] == true, "Draft required");
    if action == "refine" && !answer.is_empty() {
        let turns = goal["dialogue"]
            .as_array_mut()
            .context("Expected dialogue")?;
        ensure!(turns.len() < 12, "Too many turns");
        let question = if job["question"] == "" {
            format!("Refine {spec}")
        } else {
            string(job, "question")?.to_string()
        };
        turns.push(json!({"question":question,"answer":answer}));
        return Ok(
            json!({"goal":goal,"question":"","definition":null,"choices":[],"stage":"queued","reason":"","attempts":0}),
        );
    }
    ensure!(
        action == "confirm" && job["stage"] == "definition",
        "Stale or incomplete draft"
    );
    let approved = json!({"unit":spec["unit"],"fee":spec["fee"],"note":"","intent":goal["intent"],
        "outcome":spec["outcome"],"gates":spec["gates"],"definition_version":job["version"]});
    Ok(
        json!({"goal":approved,"stage":"queued","attempts":0,"repairs":0,"infra":0,
        "reason":"","base":null,"worker":null,"operation":null,"started":null}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sentence_punctuation_is_distinct_from_a_fraction() -> Result<()> {
        for (fee, stage) in [("3.", "definition"), ("3.5", "clarify")] {
            let goal = json!({"intent":format!("Charge 7 per parcel plus {fee}"),"dialogue":[]});
            assert_eq!(propose(&goal, r#"{"unit":7,"fee":3}"#)?["stage"], stage);
        }
        Ok(())
    }
    #[test]
    fn amounts_require_distinct_explicit_mentions() -> Result<()> {
        for intent in ["7 per parcel", "no amounts", "7.2 and -7", "7 and 17"] {
            let goal = json!({"intent":intent,"dialogue":[]});
            let p = propose(&goal, r#"{"unit":7,"fee":7}"#)?;
            assert_eq!(p["stage"], "clarify");
            assert!(p["definition"]["unit"].is_null());
        }
        Ok(())
    }
    #[test]
    fn only_confirmation_unlocks_project_checks() -> Result<()> {
        let job = json!({"stage":"clarify","question":"Shipping?", "goal":{"intent":"7 per item","dialogue":[],"draft":true}});
        assert!(decide(&job, "confirm", "").is_err());
        let next = decide(&job, "refine", "3 flat")?;
        let goal = &next["goal"];
        let mut p = propose(
            goal,
            r#"{"unit":7,"fee":3,"question":"What fee?","gates":[]}"#,
        )?;
        assert_eq!(p["stage"], "definition");
        p["goal"] = goal.clone();
        p["version"] = json!(7);
        let confirmed = decide(&p, "confirm", "")?;
        assert_eq!(confirmed["goal"]["definition_version"], 7);
        assert_eq!(confirmed["goal"]["gates"][1]["check"], "ZipCI");
        assert_eq!(confirmed["goal"]["gates"][2]["kind"], "human");
        assert!(propose(goal, r#"{"choices":[1]}"#).is_err());
        Ok(())
    }
}
