//! The facts of a checkpoint as the server keeps them: the JSON document the client writes
//! (`checkpoint::facts::Facts`). Its text parts (the person's messages, the agent's last
//! message, the output of the commands and of the last test) belong to the conversation: a
//! reader who may not read the checkpoint's conversation doesn't get them, and dropping the
//! conversation drops them (`rules::checkpoint::conversation_access`).

use serde_json::Value;

/// `facts` without the conversation's text, as a `code` checkpoint's facts are: every other
/// field stays as it is, and a field that isn't there isn't added. Repeated, it changes nothing.
pub fn without_conversation(facts: &mut Value) {
    let Some(f) = facts.as_object_mut() else {
        return;
    };
    let clear = |o: &mut serde_json::Map<String, Value>, name: &str, empty: Value| {
        if let Some(v) = o.get_mut(name) {
            *v = empty;
        }
    };
    clear(f, "user_messages", Value::Array(Vec::new()));
    clear(f, "last_agent_message", Value::Null);
    if let Some(commands) = f.get_mut("commands").and_then(Value::as_array_mut) {
        for c in commands.iter_mut().filter_map(Value::as_object_mut) {
            clear(c, "tail", Value::String(String::new()));
        }
    }
    if let Some(t) = f.get_mut("last_test").and_then(Value::as_object_mut) {
        clear(t, "tail", Value::String(String::new()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_conversation_s_text_goes_and_the_rest_stays() {
        let mut f = json!({
            "seq": 3,
            "user_messages": ["Use the old API."],
            "last_agent_message": "Done.",
            "commands": [{"command": "cargo test", "exit": 0, "tail": "ok", "at": null}],
            "last_test": {"command": "cargo test", "verdict": "passed", "summary": ["1 passed"],
                          "failing": [], "tail": "test result: ok"},
            "missing": []
        });
        without_conversation(&mut f);
        let want = json!({
            "seq": 3,
            "user_messages": [],
            "last_agent_message": null,
            "commands": [{"command": "cargo test", "exit": 0, "tail": "", "at": null}],
            "last_test": {"command": "cargo test", "verdict": "passed", "summary": ["1 passed"],
                          "failing": [], "tail": ""},
            "missing": []
        });
        assert_eq!(f, want);
        without_conversation(&mut f);
        assert_eq!(f, want);
        let mut small = json!({"seq": 1});
        without_conversation(&mut small);
        assert_eq!(small, json!({"seq": 1}));
        let mut null = Value::Null;
        without_conversation(&mut null);
        assert_eq!(null, Value::Null);
    }
}
