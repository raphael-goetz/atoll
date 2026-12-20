//! Keep the component library out of the token generator's build graph.

use std::io::{self, Write};

fn main() -> io::Result<()> {
    io::stdout()
        .lock()
        .write_all(atoll_ui::stylesheet().as_bytes())
}
