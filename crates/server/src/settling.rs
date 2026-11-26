use std::sync::Arc;
use std::time::Duration;

use tower_lsp_server::ls_types::{Position, Range, Uri};

use crate::changes::Changes;
use crate::documents::Documents;
use crate::sizes::Sizes;

/// Waits for the sizes of a document to settle: the document's queries are
/// computed, and none of the sizes in the part that matters is still being
/// fetched.
#[derive(Clone)]
pub(crate) struct Settling {
    documents: Arc<Documents>,
    sizes: Arc<Sizes>,
    changes: Changes,
    wait_limit: Duration,
}

/// A range that holds every position of a document.
pub(crate) fn whole_document() -> Range {
    Range::new(Position::new(0, 0), Position::new(u32::MAX, u32::MAX))
}

impl Settling {
    /// Waits through `changes`, which `documents` and `sizes` signal, for at
    /// most `wait_limit` each time.
    pub(crate) fn new(
        documents: Arc<Documents>,
        sizes: Arc<Sizes>,
        changes: Changes,
        wait_limit: Duration,
    ) -> Settling {
        Settling {
            documents,
            sizes,
            changes,
            wait_limit,
        }
    }

    /// Returns once the queries of the document at `uri` have been computed
    /// and no size behind a hint in `range` is pending, or when the wait limit
    /// passes, whichever comes first. A size that has failed counts as
    /// settled: it will not arrive. A document that is not open is settled.
    ///
    /// Event driven and cancel safe, see [`Changes::wait_until`].
    pub(crate) async fn wait(&self, uri: &Uri, range: &Range) {
        self.changes
            .wait_until(self.wait_limit, || self.is_settled(uri, range))
            .await;
    }

    fn is_settled(&self, uri: &Uri, range: &Range) -> bool {
        !self.documents.is_computing_queries(uri)
            && self
                .documents
                .hint_queries(uri, range)
                .iter()
                .all(|(_, query)| !self.sizes.is_pending(query))
    }
}
