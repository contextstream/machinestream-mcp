//! The folders a client has, asked when a call leaves open where it comes from.
//!
//! The protocol calls them roots. Claude Code lists the folder a session is in at the moment, so
//! this is how a session is followed that moved. The protocol is about to drop them without
//! having anything else that says so, and this is the one place that knows of them.
#![allow(deprecated)]

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rmcp::model::{
    CallToolRequestParams, InputRequest, InputRequiredResult, ListRootsRequest, ListRootsResult,
    ProtocolVersion,
};
use rmcp::service::{RequestContext, RoleServer};

use crate::checkouts::Said;

/// How long a client has to answer.
const PATIENCE: Duration = Duration::from_secs(2);

/// So many questions may stay without an answer, where a question takes the place of a call's
/// result. A client that cannot answer must not lose all its calls to them.
const TRIES: usize = 3;

/// The name under which a call brings the answer.
const FOLDERS: &str = "folders";

/// How the one client of this process answers.
#[derive(Debug, Default)]
pub struct Asking(Mutex<Asked>);

#[derive(Debug, Default)]
struct Asked {
    /// When each question was asked, for as long as there was no answer to any.
    open: Vec<Instant>,
    answers: bool,
}

impl Asked {
    /// Whether to answer a call with the question. Many calls may come at once, and none of them
    /// can bring its answer before it was asked.
    fn may_ask(&mut self, now: Instant) -> bool {
        let is_late = |asked: &&Instant| now.duration_since(**asked) >= PATIENCE;
        if self.answers || self.open.iter().filter(is_late).count() >= TRIES {
            return self.answers;
        }
        self.open.push(now);
        true
    }

    fn is_answered(&mut self) {
        self.answers = true;
        self.open.clear();
    }
}

impl Asking {
    /// What the client says without a question.
    pub fn said(
        &self,
        request: &CallToolRequestParams,
        context: &RequestContext<RoleServer>,
    ) -> Said {
        let client = context.client_capabilities();
        if client.is_none_or(|client| client.roots.is_none()) {
            return Said::Nothing;
        }
        let given = request.input_responses.as_ref();
        let Some(given) = given.and_then(|given| given.get(FOLDERS)) else {
            return Said::NotYet;
        };
        self.asked().is_answered();
        let listed = serde_json::from_value::<ListRootsResult>(given.clone());
        listed.map_or(Said::NoAnswer, |listed| Said::Has(paths(&listed)))
    }

    /// Ask it. `Err`: the call is answered with the question, and comes again with the answer.
    pub async fn ask(
        &self,
        context: &RequestContext<RoleServer>,
    ) -> Result<Said, InputRequiredResult> {
        // From this version on a server asks nothing by itself: it answers a call with a question.
        let version = context.protocol_version();
        if version.is_some_and(|version| version >= ProtocolVersion::V_2026_07_28) {
            if !self.asked().may_ask(Instant::now()) {
                return Ok(Said::NoAnswer);
            }
            let question = InputRequest::ListRoots(ListRootsRequest::default());
            let questions = [(FOLDERS.to_string(), question)];
            return Err(InputRequiredResult::from_input_requests(questions.into()));
        }
        let answer = tokio::time::timeout(PATIENCE, context.peer.list_roots()).await;
        Ok(match answer {
            Ok(Ok(listed)) => Said::Has(paths(&listed)),
            _ => Said::NoAnswer,
        })
    }

    fn asked(&self) -> MutexGuard<'_, Asked> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }
}

/// The folders of an answer. One that is no folder of this machine stays what the client wrote,
/// so that it does not look as if there were none.
fn paths(listed: &ListRootsResult) -> Vec<PathBuf> {
    let folder = |uri: &String| url::Url::parse(uri).ok()?.to_file_path().ok();
    let uris = listed.roots.iter().map(|root| &root.uri);
    uris.map(|uri| folder(uri).unwrap_or_else(|| PathBuf::from(uri)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_calls_at_once_are_all_asked() {
        let (mut asked, start) = (Asked::default(), Instant::now());
        for call in 0..20 {
            assert!(asked.may_ask(start + Duration::from_millis(call)));
        }
        // None of them got an answer.
        assert!(!asked.may_ask(start + 2 * PATIENCE));
        asked.is_answered();
        assert!((0..20).all(|_| asked.may_ask(start + 3 * PATIENCE)));
        assert!(asked.may_ask(start + 100 * PATIENCE));
    }

    #[test]
    fn a_client_that_never_answers_is_left_alone() {
        let (mut asked, start) = (Asked::default(), Instant::now());
        let after = |calls: u32| start + 2 * calls * PATIENCE;
        assert!((0..TRIES as u32).all(|call| asked.may_ask(after(call))));
        assert!(!asked.may_ask(after(TRIES as u32)));
        assert!(!asked.may_ask(after(100)));
    }

    #[test]
    fn a_folder_elsewhere_is_not_taken_for_none() {
        let listed = serde_json::json!({"roots": [
            {"uri": "file:///home/x/my%20shop", "name": "shop"},
            {"uri": "vscode-remote://ssh/home/x"},
            {"uri": "shop"},
        ]});
        let listed: ListRootsResult = serde_json::from_value(listed).unwrap();
        let expected = ["/home/x/my shop", "vscode-remote://ssh/home/x", "shop"];
        assert_eq!(paths(&listed), expected.map(PathBuf::from));
    }
}
