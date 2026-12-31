//! Keep a malformed folder from turning into a much larger error report.

use crate::Problem;

// Bound both the strings and the per-record overhead. Reserve one diagnostic
// for the location where the report ran out of space.
const MAX_PROBLEMS: usize = 256;
const MAX_TEXT: usize = 64 * 1024;
const MAX_FIELD: usize = 1024;
const OMITTED: &str = "More problems remain. Fix the reported ones and check again";

#[derive(Default)]
pub(crate) struct Problems {
    items: Vec<Problem>,
    bytes: usize,
    full: bool,
}

impl Problems {
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(crate) fn full(&self) -> bool {
        self.full
    }

    pub(crate) fn push(&mut self, mut problem: Problem) {
        if self.full() {
            return;
        }
        for field in [&mut problem.file, &mut problem.message] {
            if field.len() > MAX_FIELD {
                let end = field.floor_char_boundary(MAX_FIELD - "…".len());
                // A simple truncate would retain the large allocation.
                *field = format!("{}…", &field[..end]);
            }
        }
        self.bytes += problem.file.len() + problem.message.len();
        if self.items.len() + 1 == MAX_PROBLEMS || self.bytes + MAX_FIELD + OMITTED.len() > MAX_TEXT
        {
            self.full = true;
            problem.message = OMITTED.into();
        }
        self.items.push(problem);
    }

    pub(crate) fn finish(mut self) -> Vec<Problem> {
        self.items.sort();
        self.items
    }
}

impl Extend<Problem> for Problems {
    fn extend<T: IntoIterator<Item = Problem>>(&mut self, iter: T) {
        for item in iter {
            self.push(item);
            if self.full() {
                break;
            }
        }
    }
}
