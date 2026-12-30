//! A close-up of the sheet pulled into the sockets and the stretched jaw.
//! The last column carries ink so a 100-high glyph advances by 101.
use super::art::Tile;

pub(super) static CAUGHT: Tile = Tile {
    name: "face",
    palette: &[
        0x03020b, 0x19162d, 0x434162, 0x777e99, 0xbccbc9, 0xfff6d2, 0xa8fff8,
    ],
    rows: [
        b"2344555555554432",
        b"3455544455445443",
        b"3443223443233342",
        b"3420002342000123",
        b"3100000230000023",
        b"2000600140060002",
        b"3100002343000023",
        b"3210013444200132",
        b"4320122002230133",
        b"4321220000120233",
        b"3421300000031243",
        b"3422300000031242",
        b"2323200000022342",
        b"1323100000012321",
        b"1232100000013211",
        b"0122100000012210",
    ],
};
