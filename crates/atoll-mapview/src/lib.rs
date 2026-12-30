//! Offline Studio map viewer. Each stream belongs to one immutable report and
//! dimension. The browser owns HTTP cancellation and advances decoding and
//! upload on animation frames. No game client or server dependencies are used.

pub mod atlas;
pub mod camera;
pub mod gpu;
pub mod pick;
pub mod stream;
pub mod tile;
