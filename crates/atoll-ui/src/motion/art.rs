//! A gallery-only pixel drawing of a mill above the tide pools.

#[derive(Clone, Copy)]
pub(super) enum Sky {
    Morning,
    Dusk,
    Night,
}

impl Sky {
    pub(super) fn alt(self) -> &'static str {
        match self {
            Self::Morning => "A white windmill on a grassy cliff above turquoise water.",
            Self::Dusk => "The mill and cottages catch the last orange light across the bay.",
            Self::Night => "A crescent moon above the lit windows of the mill village.",
        }
    }

    pub(super) fn url(self) -> String {
        let [sky, horizon, sea, deep, ridge, grass, roof, wall, light] = match self {
            Self::Morning => [
                "1586cd", "b6f7ee", "43e2c6", "035584", "509ca4", "83c948", "cf5046", "fff0cf",
                "fff9b8",
            ],
            Self::Dusk => [
                "563273", "ff9863", "da6572", "33204e", "964365", "ce7651", "9c3549", "ffc389",
                "ffec97",
            ],
            Self::Night => [
                "0b1739", "3864ae", "2679a1", "081734", "243971", "21888e", "343267", "6575a0",
                "ffd775",
            ],
        };
        let sky_detail = if matches!(self, Self::Night) {
            "<path fill='#f1f5ff' d='M25 9h6v2h-4v7h6v-2h2v4h-3v1h-7v-2h-2v-8h2zM9 10h1v1H9zM17 25h1v1h-1zM64 16h1v1h-1zM51 7h1v1h-1zM115 9h1v1h-1zM74 25h1v1h-1zM41 24h1v1h-1z'/>"
        } else {
            "<path fill='#fff4bf' d='M24 13h8v2h2v2h2v8h-2v2h-2v2h-8v-2h-2v-2h-2v-8h2v-2h2z'/>
             <path fill='#ffefd6' d='M2 19h6v-2h5v2h4v1H2zM43 21h7v-2h7v-2h8v2h4v2h5v1H43zM102 14h6v-3h10v3h8v1h-24z'/>"
        };
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 72" shape-rendering="crispEdges">
          <linearGradient id="a" x2="0" y2="1"><stop stop-color="#{sky}"/><stop offset="1" stop-color="#{horizon}"/></linearGradient>
          <linearGradient id="b" x2="0" y2="1"><stop stop-color="#{sea}"/><stop offset="1" stop-color="#{deep}"/></linearGradient>
          <path fill="url(#a)" d="M0 0h128v46H0z"/>{sky_detail}
          <path fill="#{ridge}" d="M0 31h5v4h7v3h5v4h11v-2h5v-2h9v-5h7v-4h5v4h5v3h9v2h10v4h50v4H0z"/>
          <path fill="url(#b)" d="M0 46h128v26H0z"/>
          <path fill="#{light}" d="M17 46h21v1H17zM23 48h11v1H23zM18 50h13v1H18zM25 52h11v1H25zM22 55h8v1h-8zM27 58h4v1h-4zM25 61h3v1h-3z"/>
          <path fill="#{sea}" d="M4 50h8v1H4zM9 55h9v1H9zM41 52h12v1H41zM55 58h17v1H55zM38 61h8v1h-8zM68 64h12v1H68zM49 66h8v1h-8zM80 55h7v1h-7z"/>
          <path fill="#122842" d="M52 48v-5h12v-5h12v-5h19v4h33v20h-21v-3H81v-3H64v-3z"/>
          <path fill="#1e5653" d="M56 46v-4h12v-5h10v-4h18v3h32v9h-10v4h-11v-5H90v-4H77v4H63v2z"/>
          <path fill="#{grass}" d="M51 42h12v-5h11v-5h22v3h32v3H94v-3H77v4H65v5H51z"/>
          <path fill="#{wall}" d="M80 20h10v6h1v6H79v-6h1zM98 29h10v6H98zM111 27h11v8h-11z"/>
          <path fill="#{roof}" d="M78 20v-2h2v-2h2v-2h6v2h2v2h2v2zM96 30v-2h2v-2h9v2h3v2zM109 28v-2h2v-2h3v-2h5v2h3v2h2v2z"/>
          <path fill="#32263e" d="M83 28h3v4h-3zM100 31h2v4h-2zM114 31h3v4h-3zM84 9h2v19h-2zM75 18h20v2H75z"/>
          <path fill="#{light}" d="M87 24h2v2h-2zM104 31h2v2h-2zM119 30h2v3h-2z"/>
          <path fill="#fff3cd" d="M82 7h3v9h-3zM85 22h3v8h-3zM73 19h9v3h-9zM88 16h9v3h-9zM84 18h2v2h-2z"/>
          <path fill="#091b31" d="M0 51h6v5h8v5h9v5h14v3h15v3H0zM128 50h-8v6h-12v5H96v5H84v3H72v3h56z"/>
          <path fill="#185157" d="M0 51h6v2H0zM6 56h8v2H6zM14 61h9v2h-9zM23 66h14v2H23zM96 61h12v2H96zM108 56h12v2h-12zM84 66h12v2H84z"/>
        </svg>"##
        );
        let svg = svg
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("%20")
            .replace('#', "%23")
            .replace('"', "%22")
            .replace('<', "%3C")
            .replace('>', "%3E");
        format!("data:image/svg+xml,{svg}")
    }
}
