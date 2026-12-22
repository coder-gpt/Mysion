//! The "agent" side of the chat: action tags the AI can write (remember / recall / images)
//! and the on-device memory search that feeds them.
use crate::store::{Memory, MEMORY_LIMIT};

#[derive(Debug, PartialEq, Clone)]
pub enum Action {
    Remember(String),
    Forget(String),
    Recall(String),
    Image(String),
    Edit(String),
}

/// Explains the action tags to the model.
pub const TOOLS_PROMPT: &str = "\
You can trigger actions by writing a tag on its own line. The app runs them and hides the tag from the user.
[[remember: <fact or preference about the user worth keeping>]] saves a long-term memory. Save automatically, without being asked, whenever the user reveals something durable and useful for future chats: their name, where they live or work, projects they are building, tools and languages they use, preferences, goals, important people or dates. Also save when they ask you to remember something. Write each memory as one short, self-contained sentence about the user. Do not save one-off questions, passwords or other secrets, or things that will be stale tomorrow. You may write several remember tags in one reply. Never mention that you saved it unless asked.
[[recall: <search words>]] looks up saved memories. Use it only if the memories below do not contain what you need; the results arrive and you then answer normally.
[[forget: <words from the memory>]] deletes a memory when the user asks you to forget something.
[[image: <detailed visual prompt in English>]] generates a new image when the user asks you to draw, create or generate a picture.
[[edit: <instruction>]] edits the user's most recent image (for example 'make it black and white', 'remove the background', 'add a hat').
When you use image or edit, add one short friendly sentence for the user. Only use an action when it is clearly wanted.";

const NAMES: &[&str] = &["remember", "forget", "recall", "image", "edit"];

fn to_action(name: &str, arg: &str) -> Option<Action> {
    let arg = arg.trim().to_owned();
    if arg.is_empty() {
        return None;
    }
    Some(match name {
        "remember" => Action::Remember(arg),
        "forget" => Action::Forget(arg),
        "recall" => Action::Recall(arg),
        "image" => Action::Image(arg),
        "edit" => Action::Edit(arg),
        _ => return None,
    })
}

/// Pull complete `[[name: arg]]` tags out of `text`. Returns the text without them plus the actions.
pub fn parse(text: &str) -> (String, Vec<Action>) {
    let mut out = String::new();
    let mut actions = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("[[") {
        let Some(len) = rest[start + 2..].find("]]") else { break };
        let body = &rest[start + 2..start + 2 + len];
        let known = body.split_once(':').filter(|(n, _)| NAMES.contains(&n.trim().to_lowercase().as_str()));
        out.push_str(&rest[..start]);
        match known {
            Some((name, arg)) => {
                if let Some(a) = to_action(&name.trim().to_lowercase(), arg) {
                    actions.push(a);
                }
            }
            None => out.push_str(&rest[start..start + 2 + len + 2]), // not ours: keep verbatim
        }
        rest = &rest[start + 2 + len + 2..];
    }
    out.push_str(rest);
    (tidy(&out), actions)
}

/// Like `parse`, for display while a reply is still arriving: also hides an unfinished `[[...` tail.
pub fn strip_for_display(text: &str) -> String {
    let (mut clean, _) = parse(text);
    if let Some(pos) = clean.rfind("[[") {
        if !clean[pos..].contains("]]") {
            clean.truncate(pos);
        }
    }
    clean.trim_end().to_owned()
}

fn tidy(s: &str) -> String {
    // collapse the blank lines a removed tag leaves behind
    let mut out = String::new();
    let mut blank = 0;
    for line in s.lines() {
        if line.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out.trim().to_owned()
}

// ---------------------------------------------------------------------------------------------
// Memory
// ---------------------------------------------------------------------------------------------

const STOP: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "you", "your", "are", "was", "have", "has", "what", "when", "where",
    "who", "how", "can", "could", "would", "about", "from", "they", "them", "their", "his", "her", "its", "not",
    "but", "all", "any", "tell", "give", "please", "know", "remember", "like", "just",
];

fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3 && !STOP.contains(w))
        .map(str::to_owned)
        .collect()
}

fn score(mem: &Memory, q: &[String]) -> usize {
    let m = words(&mem.text);
    q.iter().filter(|w| m.iter().any(|x| x == *w || x.starts_with(w.as_str()) || w.starts_with(x.as_str()))).count()
}

/// Best-matching memories for `query`, most relevant first.
pub fn search<'a>(mems: &'a [Memory], query: &str, k: usize) -> Vec<&'a Memory> {
    let q = words(query);
    let mut scored: Vec<(usize, &Memory)> = mems.iter().map(|m| (score(m, &q), m)).filter(|(s, _)| *s > 0).collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.created.cmp(&a.1.created)));
    scored.into_iter().take(k).map(|(_, m)| m).collect()
}

/// Text block with the memories worth showing the model for this user message.
pub fn context(mems: &[Memory], user_text: &str) -> String {
    if mems.is_empty() {
        return "You have no saved memories about this user yet.".into();
    }
    let mut picked: Vec<&Memory> = Vec::new();
    if mems.len() <= 25 {
        picked.extend(mems.iter());
    } else {
        picked.extend(search(mems, user_text, 12));
        let mut recent: Vec<&Memory> = mems.iter().collect();
        recent.sort_by(|a, b| b.created.cmp(&a.created));
        for m in recent.into_iter().take(8) {
            if !picked.iter().any(|p| p.id == m.id) {
                picked.push(m);
            }
        }
    }
    let mut s = String::from("Saved memories about the user (use them naturally when relevant):\n");
    for m in picked {
        s.push_str("- ");
        s.push_str(&m.text);
        s.push('\n');
    }
    s
}

/// Add a memory unless an equivalent one exists. Returns true if stored.
pub fn remember(mems: &mut Vec<Memory>, text: &str, id: u64, now: u64) -> bool {
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(500).collect();
    if text.is_empty() || mems.iter().any(|m| m.text.eq_ignore_ascii_case(&text)) {
        return false;
    }
    mems.insert(0, Memory { id, text, created: now });
    mems.truncate(MEMORY_LIMIT);
    true
}

/// Remove the memory that best matches `what`. Returns how many were removed.
pub fn forget(mems: &mut Vec<Memory>, what: &str) -> usize {
    let w = what.trim().to_lowercase();
    if w.is_empty() {
        return 0;
    }
    let before = mems.len();
    mems.retain(|m| !m.text.to_lowercase().contains(&w));
    if mems.len() < before {
        return before - mems.len();
    }
    let q = words(what);
    let best = mems.iter().enumerate().map(|(i, m)| (score(m, &q), i)).filter(|(s, _)| *s > 0).max_by_key(|(s, _)| *s);
    if let Some((_, i)) = best {
        mems.remove(i);
        return 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem(id: u64, t: &str) -> Memory {
        Memory { id, text: t.into(), created: id }
    }

    #[test]
    fn parses_and_strips_tags() {
        let (clean, acts) = parse("Sure! [[remember: User's dog is called Biscuit]]\nHere you go.\n\n\n[[image: a corgi on a skateboard]]");
        assert_eq!(clean, "Sure!\nHere you go.");
        assert_eq!(
            acts,
            vec![Action::Remember("User's dog is called Biscuit".into()), Action::Image("a corgi on a skateboard".into())]
        );
    }

    #[test]
    fn leaves_unknown_double_brackets_alone() {
        let (clean, acts) = parse("see [[wiki: link]] and [[image: sunrise timelapse]]");
        assert_eq!(clean, "see [[wiki: link]] and");
        assert_eq!(acts, vec![Action::Image("sunrise timelapse".into())]);
    }

    #[test]
    fn hides_unfinished_tag_while_streaming() {
        assert_eq!(strip_for_display("Drawing it now [[image: a red"), "Drawing it now");
        assert_eq!(strip_for_display("Hello [[remember: x]] there"), "Hello  there");
    }

    #[test]
    fn memory_search_and_context() {
        let mems = vec![mem(1, "Lives in Manila"), mem(2, "Favourite food is sinigang"), mem(3, "Works as a Rust developer")];
        let hits = search(&mems, "what food do I like", 5);
        assert_eq!(hits[0].id, 2);
        let ctx = context(&mems, "hi");
        assert!(ctx.contains("Manila") && ctx.contains("Rust"));
        assert!(context(&[], "hi").contains("no saved memories"));
    }

    #[test]
    fn remember_dedupes_and_forget_matches() {
        let mut mems = Vec::new();
        assert!(remember(&mut mems, "Likes tea", 1, 10));
        assert!(!remember(&mut mems, "likes tea", 2, 11));
        assert!(remember(&mut mems, "Works at a bank in Cebu", 3, 12));
        assert_eq!(forget(&mut mems, "tea"), 1);
        assert_eq!(forget(&mut mems, "where I work"), 1);
        assert!(mems.is_empty());
    }
}
