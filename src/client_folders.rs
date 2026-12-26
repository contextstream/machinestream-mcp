//! The folders a client has, asked when a call leaves open where it comes from.
//!
//! The protocol calls them roots. Claude Code lists the folder a session is in at the moment, so
//! this is how a session is followed that moved. The protocol is about to drop them without
//! having anything else that says so, and this is the one place that knows of them.
#![allow(deprecated)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, InputRequest, InputRequiredResult, ListRootsRequest, ListRootsResult,
    ProtocolVersion,
};
use rmcp::service::{RequestContext, RoleServer};

use crate::checkouts::Said;

/// How long a client has to answer.
const PATIENCE: Duration = Duration::from_secs(2);

/// So many questions in a row may stay without an answer, where a question takes the place of a
/// call's result. A client that cannot answer must not lose all its calls to them.
const TRIES: u32 = 3;

/// The name under which a call brings the answer.
const FOLDERS: &str = "folders";

/// How the one client of this process answers.
#[derive(Debug, Default)]
pub struct Asking {
    /// The questions since its last answer.
    open: AtomicU32,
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
        self.open.store(0, Ordering::Relaxed);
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
            if self.open.fetch_add(1, Ordering::Relaxed) >= TRIES {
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
