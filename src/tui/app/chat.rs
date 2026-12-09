//! The chat page: conversations, sending a prompt, and its streamed run.

use crate::cmd::new_uuid;
use crate::tui::chat::{ActiveRun, ChatFocus, Conversation, RunRequest};
use crate::tui::chat_options::{self, PickerKey};
use crate::tui::fetch::{FetchTarget, Request, Task};
use crate::tui::palette::{Action, Entry};

use super::{App, Tone, CHAT};

impl App {
    pub(super) fn load_chat_list(&mut self) {
        let id = self.fetch_get(
            FetchTarget::ChatList,
            "chat",
            "/chat/conversations?assistantMode=chat".to_string(),
        );
        self.awaiting_chat_list = Some(id);
    }

    /// Asks once, when the composer is first used, for the models and
    /// levels it offers.
    fn ensure_chat_catalog(&mut self) {
        if self.chat.options.requested {
            return;
        }
        self.chat.options.requested = true;
        let id = self.next_id();
        self.outbox.push(Request::Task(Task::new(
            id,
            FetchTarget::ChatCatalog,
            "load chat models",
            chat_options::fetch_catalog,
        )));
    }

    /// `result` is the catalog task's reply, or why it failed in words.
    pub(super) fn chat_catalog_loaded(&mut self, result: Result<serde_json::Value, String>) {
        match result {
            Ok(reply) => self.chat.options.set_catalog(&reply),
            Err(why) => {
                // Asked again on the next reload; runs use the chat's own model meanwhile.
                self.chat.options.requested = false;
                self.set_status(Tone::Error, why);
            }
        }
    }

    /// Ctrl+L: the model picker.
    pub(super) fn open_model_picker(&mut self) {
        self.ensure_chat_catalog();
        if !self.chat.options.open_picker() {
            self.set_status(
                Tone::Info,
                "The models are still loading · try again in a moment",
            );
        }
    }

    pub(super) fn on_model_picker_key(&mut self, key: crossterm::event::KeyEvent) {
        match self.chat.options.picker_key(key) {
            Ok(PickerKey::Picked(label)) => self.set_status(Tone::Ok, format!("Model: {label}")),
            Ok(PickerKey::Kept) => {}
            Err(err) => self.set_status(Tone::Error, err),
        }
    }

    /// Ctrl+T: the next reasoning effort the model offers.
    pub(super) fn cycle_effort(&mut self) {
        match self.chat.options.cycle_effort() {
            Some(effort) => self.set_status(Tone::Info, format!("Reasoning effort: {effort}")),
            None => self.set_status(Tone::Info, "This model offers no other reasoning effort"),
        }
    }

    /// Shift+Tab: the next permission level the server offers.
    pub(super) fn cycle_permission(&mut self) {
        let level = self.chat.options.cycle_permission();
        self.set_status(Tone::Info, format!("Permission: {}", level.label()));
    }

    pub(super) fn load_transcript(&mut self, conversation_id: &str) {
        let path = format!("/chat/conversations/{}", crate::cmd::seg(conversation_id));
        let id = self.fetch_get(
            FetchTarget::ChatTranscript {
                conversation_id: conversation_id.to_string(),
            },
            "chat",
            path,
        );
        self.awaiting_transcript = Some(id);
    }

    pub(super) fn open_conversation(&mut self, conversation: Conversation) {
        if self.chat.is_streaming() {
            self.set_status(Tone::Error, "A reply is still streaming · Esc cancels it");
            return;
        }
        self.remember(Entry {
            label: conversation.title.clone(),
            hint: "recent chat",
            action: Action::OpenConversation {
                id: conversation.id.clone(),
                title: conversation.title.clone(),
            },
        });
        let id = conversation.id.clone();
        self.chat.open_conversation(conversation);
        self.chat.focus = ChatFocus::Composer;
        self.load_transcript(&id);
        self.ensure_chat_catalog();
    }

    /// `i`: type in the composer.
    pub(super) fn focus_composer(&mut self) {
        self.chat.focus = ChatFocus::Composer;
        self.ensure_chat_catalog();
    }

    pub(super) fn new_chat(&mut self) {
        if self.chat.is_streaming() {
            self.set_status(Tone::Error, "A reply is still streaming · Esc cancels it");
            return;
        }
        self.open_and_focus(CHAT);
        self.chat.new_chat();
        self.ensure_chat_catalog();
        self.set_status(Tone::Info, "New chat · type your question and press Enter");
    }

    pub(super) fn send_prompt(&mut self) {
        let Some((conversation_id, prompt, title)) = self.chat.take_prompt(new_uuid) else {
            return;
        };
        let tag = self.next_id();
        self.chat.run = Some(ActiveRun { tag, run_id: None });
        self.outbox.push(Request::StartChat(RunRequest {
            tag,
            conversation_id,
            prompt,
            title,
            composer: self.chat.options.choice(),
        }));
        self.set_status(Tone::Info, "Thinking… · Esc to cancel");
    }

    pub(super) fn cancel_run(&mut self) {
        if let Some(run) = &self.chat.run {
            self.outbox.push(Request::CancelChat {
                tag: run.tag,
                run_id: run.run_id.clone(),
            });
            self.set_status(Tone::Info, "Cancelling…");
        }
    }

    pub fn chat_update(&mut self, tag: u64, update: crate::tui::chat::ChatUpdate) {
        if self.chat.run.as_ref().map(|r| r.tag) != Some(tag) {
            return;
        }
        let ending = matches!(
            update,
            crate::tui::chat::ChatUpdate::Finished { .. }
                | crate::tui::chat::ChatUpdate::Failed(_)
                | crate::tui::chat::ChatUpdate::Paused(_)
        );
        self.chat.apply(update);
        if ending {
            // The list picks up the new chat's title and ordering.
            self.load_chat_list();
            self.set_status(Tone::Ok, "Reply finished");
        }
    }
}

#[cfg(test)]
mod tests {

    use crate::tui::app::test_support::*;
    use crate::tui::app::Focus;

    use crossterm::event::KeyCode;

    use crate::tui::chat::ChatFocus;
    use crate::tui::chat::ChatUpdate;
    use crate::tui::fetch::Request;

    use crate::tui::palette::Action;
    use serde_json::json;

    #[test]
    fn starts_on_chat_and_loads_conversations() {
        let app = app();
        assert!(app.is_chat());
        assert_eq!(app.focus, Focus::Sidebar);
        assert_eq!(
            last_fetch(&app).path,
            "/chat/conversations?assistantMode=chat"
        );
    }

    #[test]
    fn chat_send_streams_and_cancels() {
        let mut app = app();
        answer(
            &mut app,
            json!({"conversations": [{"conversationId": "c1", "conversationName": "First"}]}),
        );
        press(&mut app, &[KeyCode::Enter, KeyCode::Enter]);
        assert_eq!(app.chat.open.as_ref().unwrap().id, "c1");
        assert_eq!(last_fetch(&app).path, "/chat/conversations/c1");
        answer(
            &mut app,
            json!({"messages": [{"speaker": "Human", "message": "hi"}]}),
        );
        assert_eq!(app.chat.focus, ChatFocus::Composer);
        for c in "next q".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        press(&mut app, &[KeyCode::Enter]);
        let Some(Request::StartChat(run)) = app.outbox.last().cloned() else {
            panic!("no chat run queued");
        };
        assert_eq!(
            (run.conversation_id.as_str(), run.prompt.as_str()),
            ("c1", "next q")
        );
        app.chat_update(
            run.tag,
            ChatUpdate::Started {
                run_id: "r1".into(),
            },
        );
        app.chat_update(run.tag, ChatUpdate::Text("answer".into()));
        app.chat_update(run.tag + 99, ChatUpdate::Text("stale".into()));
        assert_eq!(app.chat.messages.last().unwrap().text, "answer");
        press(&mut app, &[KeyCode::Esc]);
        assert!(matches!(
            app.outbox.last(),
            Some(Request::CancelChat { run_id: Some(id), .. }) if id == "r1"
        ));
        app.chat_update(
            run.tag,
            ChatUpdate::Finished {
                status: Some("cancelled".into()),
            },
        );
        assert!(!app.chat.is_streaming());
    }

    #[test]
    fn the_composer_picks_model_effort_and_permission() {
        use crate::cmd::chat_compose::Permission;
        use crate::tui::fetch::FetchTarget;
        use crossterm::event::{KeyEvent, KeyModifiers};
        let mut app = app();
        let asks = |app: &crate::tui::app::App| {
            app.outbox
                .iter()
                .filter(|r| matches!(r, Request::Task(t) if t.target == FetchTarget::ChatCatalog))
                .count()
        };
        assert_eq!(asks(&app), 0, "nothing is asked until the composer is used");
        app.run_action(Action::NewChat);
        app.run_action(Action::NewChat);
        assert_eq!(asks(&app), 1, "the models are asked for once");
        let catalog_task = app.outbox.iter().find_map(|r| match r {
            Request::Task(task) if task.target == FetchTarget::ChatCatalog => Some(task.id),
            _ => None,
        });
        let id = catalog_task.expect("the chat page asks for the models");
        app.fetched(
            id,
            FetchTarget::ChatCatalog,
            Ok(json!({"capabilities": {
                "defaultGroundzeroMode": "s", "defaultReasoningEffort": "low",
                "groundzeroModes": [{"value": "s", "label": "Sonnet", "reasoningEfforts": ["low"]},
                                    {"value": "o", "label": "Opus", "reasoningEfforts": ["low", "high"]}],
                "features": {"approvalPolicies": ["ask", "confirm_destructive", "auto"]}},
                "connections": []})),
        );
        app.run_action(Action::NewChat);
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        app.on_key(ctrl('l'));
        press(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        app.on_key(ctrl('t'));
        app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(app.chat.options.label(), "Opus · high · Allow");
        let screen = draw(&mut app, 120, 30);
        assert!(screen.contains("Opus · high · Allow"), "{screen}");
        for c in "hi".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        press(&mut app, &[KeyCode::Enter]);
        let Some(Request::StartChat(run)) = app.outbox.last().cloned() else {
            panic!("no chat run queued");
        };
        assert_eq!(run.composer.permission, Permission::Allow);
        let selection = run.composer.selection.unwrap();
        assert_eq!(
            (selection.model.key(), selection.effort.as_deref()),
            ("o".into(), Some("high"))
        );
    }

    #[test]
    fn new_chat_gets_a_fresh_conversation_id() {
        let mut app = app();
        app.run_action(Action::NewChat);
        for c in "hello".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        press(&mut app, &[KeyCode::Enter]);
        let Some(Request::StartChat(run)) = app.outbox.last().cloned() else {
            panic!("no chat run queued");
        };
        assert_eq!(run.conversation_id.len(), 36);
        assert_eq!(run.title.as_deref(), Some("hello"));
    }
}
