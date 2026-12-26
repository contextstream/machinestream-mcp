//! The folders a client has, asked with each call.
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

/// How long a client has to answer.
const PATIENCE: Duration = Duration::from_secs(2);

/// The name under which a call brings the answer.
const FOLDERS: &str = "folders";

/// What is known of how the one client of this process answers. A client that has folders and
/// does not list them must not lose its calls to the question.
#[derive(Debug, Default)]
pub struct Asking(Mutex<Asked>);

#[derive(Debug, Default)]
struct Asked {
    first: Option<Instant>,
    answered: bool,
    gave_up: bool,
}

impl Asked {
    /// Whether to answer a call with the question. The client makes the call again at once with
    /// its folders, so one that did not in good time is not asked any more.
    fn may_ask_within(&mut self, now: Instant) -> bool {
        let first = *self.first.get_or_insert(now);
        self.answered || now.duration_since(first) < PATIENCE
    }
}

impl Asking {
    /// The folders the client lists for this call. `Err`: the call is answered with the question.
    pub async fn folders(
        &self,
        request: &CallToolRequestParams,
        context: &RequestContext<RoleServer>,
    ) -> Result<Vec<PathBuf>, InputRequiredResult> {
        let client = context.client_capabilities();
        if client.is_none_or(|client| client.roots.is_none()) {
            return Ok(Vec::new());
        }
        // From this version on a server asks nothing by itself: it answers a call with a question.
        let version = context.protocol_version();
        if version.is_some_and(|version| version >= ProtocolVersion::V_2026_07_28) {
            let given = request.input_responses.as_ref();
            if let Some(given) = given.and_then(|given| given.get(FOLDERS)) {
                self.asked().answered = true;
                let listed = serde_json::from_value::<ListRootsResult>(given.clone());
                return Ok(listed.map_or_else(|_| Vec::new(), |listed| paths(&listed)));
            }
            if self.asked().may_ask_within(Instant::now()) {
                let question = InputRequest::ListRoots(ListRootsRequest::default());
                let questions = [(FOLDERS.to_string(), question)];
                return Err(InputRequiredResult::from_input_requests(questions.into()));
            }
            return Ok(Vec::new());
        }
        if self.asked().gave_up {
            return Ok(Vec::new());
        }
        match tokio::time::timeout(PATIENCE, context.peer.list_roots()).await {
            Ok(Ok(listed)) => Ok(paths(&listed)),
            _ => {
                self.asked().gave_up = true;
                Ok(Vec::new())
            }
        }
    }

    fn asked(&self) -> MutexGuard<'_, Asked> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }
}

fn paths(listed: &ListRootsResult) -> Vec<PathBuf> {
    let urls = listed.roots.iter().map(|root| url::Url::parse(&root.uri));
    urls.filter_map(|url| url.ok()?.to_file_path().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_that_never_answers_is_left_alone() {
        let (mut asked, start) = (Asked::default(), Instant::now());
        // Several calls may come at once, before any of them can bring an answer.
        assert!(asked.may_ask_within(start));
        assert!(asked.may_ask_within(start + Duration::from_millis(500)));
        assert!(!asked.may_ask_within(start + PATIENCE));
        asked.answered = true;
        assert!(asked.may_ask_within(start + 100 * PATIENCE));
    }

    #[test]
    fn only_folders_of_this_machine_are_taken() {
        let listed = serde_json::json!({"roots": [
            {"uri": "file:///home/x/my%20shop", "name": "shop"},
            {"uri": "vscode-remote://ssh/home/x"},
            {"uri": "shop"},
        ]});
        let listed: ListRootsResult = serde_json::from_value(listed).unwrap();
        assert_eq!(paths(&listed), [PathBuf::from("/home/x/my shop")]);
    }
}
