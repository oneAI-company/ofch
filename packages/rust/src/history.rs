//! Keeps the chat history complete. Every call of the model needs exactly one answer, in the same order; without one,
//! every later request of the session fails.

use serde_json::{json, Value};

pub fn answer(name: &str, exit_code: i32, output: &str) -> Value {
    json!({ "functionResponse": { "name": name, "response": { "exit_code": exit_code, "output": output } } })
}

/// What the model reads about a call that did not run. The notice says why. Without one it was not a policy.
pub fn blocked_output(notice: &str) -> String {
    match notice.trim() {
        "" => "[Not run]".to_string(),
        notice => format!("[Not run: blocked by a safety policy. {notice}]"),
    }
}

pub fn call_name(call: &Value) -> &str {
    call["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("bash")
}

fn is_same(a: &Value, b: &Value) -> bool {
    let args = |c: &Value| if c["args"].is_object() { c["args"].clone() } else { json!({}) };
    call_name(a) == call_name(b) && args(a) == args(b)
}

/// The calls that need an answer, and whether each may run. A blocked call stays in the history but is missing in
/// `allowed`.
pub fn calls_to_answer(model_content: &Value, allowed: &[Value]) -> Vec<(Value, bool)> {
    let mut open: Vec<&Value> = allowed.iter().collect();
    let mut calls = Vec::new();
    for call in calls_in(model_content) {
        match open.iter().position(|a| is_same(a, call)) {
            Some(i) => calls.push((open.remove(i).clone(), true)),
            None => calls.push((call.clone(), false)),
        }
    }
    if calls.is_empty() {
        return allowed.iter().map(|a| (a.clone(), true)).collect();
    }
    calls
}

fn calls_in(entry: &Value) -> impl Iterator<Item = &Value> {
    entry["parts"].as_array().into_iter().flatten().map(|p| &p["functionCall"]).filter(|c| c.is_object())
}

fn is_answer(part: &Value) -> bool {
    part["functionResponse"].is_object()
}

/// Adds the answers that older versions left out for blocked calls, so that such a session works again.
pub fn add_missing_answers(contents: &mut Vec<Value>) {
    let mut i = 0;
    while i < contents.len() {
        let calls: Vec<String> = calls_in(&contents[i]).map(|c| call_name(c).to_string()).collect();
        i += 1;
        if contents[i - 1]["role"] != "model" || calls.is_empty() {
            continue;
        }
        let has_answers = |e: &Value| e["parts"].as_array().is_some_and(|p| p.iter().any(is_answer));
        if !contents.get(i).is_some_and(has_answers) {
            contents.insert(i, json!({ "role": "user", "parts": [] }));
        }
        let Some(parts) = contents[i]["parts"].as_array_mut() else { continue };
        let (mut given, rest): (Vec<Value>, Vec<Value>) = parts.drain(..).partition(is_answer);
        if given.len() < calls.len() {
            given = calls
                .iter()
                .map(|name| match given.iter().position(|g| g["functionResponse"]["name"] == **name) {
                    Some(n) => given.remove(n),
                    None => answer(name, 126, &blocked_output("")),
                })
                .collect();
        }
        parts.extend(given.into_iter().chain(rest));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: Value) -> Value {
        json!({ "name": name, "args": args })
    }

    fn model(calls: &[Value]) -> Value {
        json!({ "role": "model", "parts": calls.iter().map(|c| json!({ "functionCall": c })).collect::<Vec<_>>() })
    }

    #[test]
    fn calls_are_matched_by_name_and_args() {
        let (a, b) = (call("bash", json!({ "command": "a" })), call("bash", json!({ "command": "b" })));
        let runs = |calls: &[Value], allowed: &[Value]| calls_to_answer(&model(calls), allowed).into_iter().map(|c| c.1).collect::<Vec<_>>();
        assert_eq!(runs(&[a.clone(), b.clone(), a.clone()], &[b.clone(), a.clone()]), [true, true, false]);
        assert_eq!(runs(&[a.clone(), b.clone()], &[]), [false, false]);
        // A server that sends no args means the same as empty ones
        assert_eq!(runs(&[json!({ "name": "view" })], &[call("view", json!({}))]), [true]);
        // Without calls in the history there is nothing to compare with
        assert_eq!(runs(&[], &[a, b]), [true, true]);
    }

    #[test]
    fn missing_answers_are_added_and_the_rest_stays() {
        let text = |t: &str| json!({ "role": "user", "parts": [{ "text": t }] });
        let user = |parts: &[Value]| json!({ "role": "user", "parts": parts });
        let (bash, view) = (call("bash", json!({})), call("view_image", json!({})));
        let ok = |name| answer(name, 0, "ok");
        let blocked = |name| answer(name, 126, "[Not run]");

        let good = vec![text("1"), model(&[bash.clone(), view.clone()]), user(&[ok("bash"), ok("view_image")]), text("2")];
        let mut contents = good.clone();
        add_missing_answers(&mut contents);
        assert_eq!(contents, good);

        let mut contents = vec![model(&[bash.clone(), view.clone()]), user(&[ok("view_image"), json!({ "text": "hint" })]), model(&[bash]), text("2")];
        add_missing_answers(&mut contents);
        assert_eq!(contents[1], user(&[blocked("bash"), ok("view_image"), json!({ "text": "hint" })]));
        assert_eq!(contents[3..], [user(&[blocked("bash")]), text("2")]);
    }
}
