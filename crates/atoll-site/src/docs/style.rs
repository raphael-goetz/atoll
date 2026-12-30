//! Only the four shared cards travel with the landing page and handout.

pub(crate) const EVENING_CSS: &str = r#"
.site .evening { display:grid; grid-template-columns:repeat(4,minmax(0,1fr)); gap:16px; list-style:none; margin:0; padding:0 }
.evening a { display:grid; grid-template-columns:1fr auto; align-content:start; height:100%; padding:24px;
  background:var(--card); border:1px solid var(--card-edge); text-decoration:none; color:var(--muted) }
.evening a:is(:hover,:focus-visible) { color:var(--text); border-color:var(--card-edge-hover) }
.site .evening .ui-tag { display:grid; justify-self:start; place-items:center; width:32px; height:32px; padding:0; font:400 1.75rem/1 var(--font-display) }
.evening strong { grid-column:1/-1; margin:20px 0 6px; color:var(--text); font:400 2rem/1 var(--font-display) }
.evening a>span:last-child { grid-column:1/-1 }
@media (width < 1024px) { .site .evening { grid-template-columns:repeat(2,minmax(0,1fr)) } }
@media (360px <= width <= 48rem) {
  .topbar .wide { grid-template-columns:1fr auto auto; column-gap:16px }
  .topbar .links { display:flex }
  .topbar .links a:not(:last-child) { display:none }
}
@media (width < 600px) {
  .site .evening { grid-template-columns:minmax(0,1fr); gap:12px }
  .evening a { grid-template-columns:auto 1fr auto; column-gap:16px; padding:16px }
  .evening :is(.ui-tag,svg) { grid-row:1/3 }
  .evening svg { grid-column:3 }
  .evening strong,.evening a>span:last-child { grid-column:2; margin:0 }
}
"#;

pub(super) const CSS: &str = r#"
/* The masthead, reading columns and footer share one outer edge. */
.site { --guide-width:min(1280px,100% - 64px) }
.site :is(.wide,.ui-section-container,.doc-layout) { inline-size:var(--guide-width) }
@media (1024px <= width < 1280px) {
  .site:has(.doc-layout) { --guide-width:min(1024px,100% - 64px) }
}
@media (width < 1024px) {
  .site { --guide-width:calc(100% - 48px) }
  .site:has(.doc-layout) { --guide-width:min(720px,100% - 48px) }
}

/* Guide front page */
.site .brand img { width:152px; height:32px }
@media (width <= 30rem) {
  .topbar .brand img { width:108px; object-fit:none; object-position:right }
}
.doc-start { padding-block:64px var(--section-space) }
.doc-intro { display:grid; justify-items:center; gap:16px; text-align:center }
.doc-intro p { font:var(--type-lead); color:var(--muted); max-width:42ch; text-wrap:balance }
.doc-start section { margin-top:72px }
.doc-start h2 { margin-bottom:28px }
.first-night { position:relative }
.site .reader-friend { position:absolute; width:88px; height:76px; right:24px; top:2px; image-rendering:pixelated; pointer-events:none }
.topics { display:grid; grid-template-columns:repeat(6,minmax(0,1fr)); gap:24px; align-items:start }
.topic { grid-column:span 2; background:var(--card); border:1px solid var(--card-edge); padding:24px }
.topic:nth-child(-n+2) { grid-column:span 3 }
.topic:only-child { grid-column:1/-1 }
.topic h3 { display:flex; align-items:center; flex-wrap:wrap; gap:16px; margin-bottom:16px }
.topic a,.topic summary { color:var(--edge-strong); min-height:44px; display:flex; border-top:1px solid var(--border); padding-block:8px; text-decoration:none }
.topic summary { align-items:center; justify-content:space-between; color:var(--accent); gap:12px }
.topic :is(a,summary):is(:hover,:focus-visible) { color:var(--text); text-decoration:underline }
.dev-links { display:flex; align-items:center; gap:12px 32px; flex-wrap:wrap; border-top:1px solid var(--border); padding-top:40px }
.dev-links h2 { display:flex; align-items:center; gap:16px; font-size:2.5rem; margin:0 auto 0 0 }
.dev-links a,.improve { gap:8px; min-height:44px }

/* Navigation and outline */
.doc-layout { display:grid; align-items:start; margin-inline:auto;
  grid-template-columns:264px minmax(0,720px) 208px; gap:44px;
  padding-block:48px var(--section-space) }
/* Both stick where they begin, so scrolling and another page never move them. */
.doc-side,.doc-toc { position:sticky; top:120px; max-height:calc(100dvh - 160px); scrollbar-width:thin }
.doc-side { display:flex; flex-direction:column; gap:24px; z-index:2 }
.doc-menu,.doc-toc { overflow:auto; overscroll-behavior:contain; padding:4px; margin:-4px }
.doc-menu summary { display:flex; align-items:center; justify-content:space-between; padding:12px; background:var(--card); border:1px solid var(--card-edge) }
.doc-menu summary:is(:hover,:focus-visible) { background:var(--raised); border-color:var(--card-edge-hover) }
.doc-layout :is(.doc-toc,.chapters) h2,.doc-pager span {
  color:var(--muted); font:400 1rem/1.25 var(--font-pixel); letter-spacing:var(--tracking-label); text-transform:uppercase; text-wrap:wrap }
.chapters h2 { margin:28px 0 8px 12px }
.doc-toc h2 { margin:4px 0 12px 12px }
.chapters a,.doc-toc a { display:flex; min-height:36px; border-left:2px solid transparent; color:var(--muted);
  padding:7px 10px; text-decoration:none; font:400 .875rem/1.5 var(--font-body) }
:is(.chapters,.doc-toc) a:is(:hover,:focus-visible) { color:var(--text); background:var(--surface) }
:is(.chapters,.doc-toc) a[aria-current] { color:var(--text); border-color:var(--tag-blue); background:var(--raised) }
.doc-toc a { transition:none }
/* The list opens with the current page in its middle, before the first paint.
   Browsers that cannot do that hold it there with a snap point for a moment. */
@supports (scroll-initial-target:nearest) {
  html:not([data-reader=on]) .chapters [aria-current] { scroll-initial-target:nearest; scroll-margin-block-start:calc(50dvh - 134px) }
}
@supports not (scroll-initial-target:nearest) {
  .chapters [aria-current] { scroll-snap-align:center; scroll-margin-block:0 }
  .site .doc-menu { animation:open-at-page .3s!important }
  @keyframes open-at-page { from,to { scroll-snap-type:y mandatory } }
}
@media (width >= 1024px) {
  @supports selector(details::details-content) {
    .doc-menu summary { display:none }
    .doc-menu::details-content { content-visibility:visible }
  }
}
@media (width < 1280px) {
  .doc-layout { grid-template-columns:264px minmax(0,720px); gap:40px }
  .doc-toc { display:none }
}
@media (width < 1024px) {
  .doc-layout { grid-template-columns:minmax(0,720px); padding-top:16px; gap:36px }
  .doc-side { position:static; gap:12px; max-height:none }
  .doc-menu { max-height:64dvh }
  .doc-menu summary { position:sticky; top:0; z-index:1 }
  .doc-menu[open] { border-bottom:1px solid var(--border) }
  .chapters a { min-height:44px }
  .topbar :is(.brand,.links a) { min-width:44px; min-height:44px; justify-content:center }
  .topics { grid-template-columns:repeat(2,minmax(0,1fr)); gap:16px }
  .topics .topic { grid-column:auto }
  .topic:last-child:nth-child(odd) { grid-column:1/-1 }
}

/* Search, Copy and the mark in the outline wait for the reader. Paint them in
   their place at once, so that nothing moves when it arrives. */
.doc-search { width:100%; position:relative; z-index:3 }
@media (scripting:none) {
  .doc-search,.prose [data-copy] { display:none }
  .doc-toc a:not(:hover,:focus-visible) { color:var(--muted); border-color:transparent; background:none }
}
.doc-search label { display:flex; align-items:center; gap:10px; padding-inline:12px; min-height:48px;
  color:var(--muted); background:var(--surface); border:1px solid var(--edge); cursor:text }
.doc-search label:focus-within { outline:2px solid var(--focus); outline-offset:2px }
.doc-search input { flex:1; border:none; background:none; color:var(--text); width:100%; min-height:44px; padding:0 }
.doc-search input:focus-visible { outline:none }
.doc-intro .doc-search { max-width:620px; margin-top:12px }
.doc-intro .doc-search label { padding-inline:20px; min-height:64px }
.doc-intro .doc-search input { font-size:1.125rem }
[data-found]:empty { display:none }
[data-found] { position:absolute; inset:calc(100% + 8px) auto auto 0; width:min(520px,100vw - 64px);
  max-height:min(480px,48dvh); padding:8px; overflow:auto; overscroll-behavior:contain; text-align:left;
  border:1px solid var(--edge); background:var(--surface) }
.doc-intro [data-found] { width:100% }
[data-found] .found { display:grid; gap:4px; padding:12px; color:var(--text); text-decoration:none; border-left:2px solid transparent; overflow-wrap:anywhere }
.found+.found { border-top:1px solid var(--border) }
[data-found] .found:is(:hover,:focus-visible,[aria-current=true],[aria-selected=true]) { border-left-color:var(--tag-blue); background:var(--raised) }
.found-page { font-weight:600 }
.found-text { font-size:.875rem; color:var(--edge-strong) }
.found mark { background:var(--tag-yellow); color:var(--on-tag-yellow) }

/* Going to another page exchanges the content only. The header and the list
   of all pages show their new state at once, without a fade of their own. */
.topbar { view-transition-name:site-bar }
@media (width >= 1024px) { .doc-side { view-transition-name:page-list } }
::view-transition { pointer-events:none }
::view-transition-old(root),::view-transition-new(root) { animation-duration:.14s }
::view-transition-old(site-bar),::view-transition-old(page-list) { display:none }
::view-transition-group(site-bar),::view-transition-new(site-bar),
::view-transition-group(page-list),::view-transition-new(page-list) { animation:none }
[data-fade] :is(main>*,.doc-toc) { animation:content-in .14s }
@keyframes content-in { from { opacity:0 } }

/* Guide chapters */
.prose { font:400 1rem/1.75 var(--font-body); color:var(--edge-strong); overflow-wrap:anywhere; display:flow-root }
.prose :is(h1,h2,h3,h4,h5,h6,.old-anchor) { scroll-margin-block-start:96px }
/* The focus goes to a heading so that reading continues there. */
.prose :is(h1,h2,h3,h4,h5,h6,.old-anchor):focus { outline:none }
.prose :is(h1,h2,h3,h4,h5,h6):target,.prose :is(p,li,td):has(>.old-anchor:target) { background:var(--selected); outline:4px solid var(--selected) }
.site .prose h1 { font-size:3.75rem; line-height:.97; margin-top:16px }
.prose h1+p { font:var(--type-lead); color:var(--muted); text-wrap:pretty }
.prose :where(ul,ol,blockquote) { margin:0; padding-left:24px }
.prose>*+*,.prose :is(li,aside,blockquote)>*+:is(p,ol,ul,div) { margin-top:16px }
.site .prose h2 { font-size:2.625rem; margin-top:56px }
.site .prose h3 { font-size:2rem; margin-top:32px }
.prose :is(h4,h5,h6) { margin-top:28px; color:var(--text); font-size:1.125rem }
.prose a { display:inline }
.prose strong { color:var(--text) }
.prose figure { display:grid; gap:24px; margin-block:24px }
.prose figcaption { color:var(--muted) }
.prose img { width:auto; max-width:100%; margin-inline:auto; border:1px solid var(--border) }
.prose :not(pre)>code { background:var(--raised); padding:2px 5px; color:var(--text); box-decoration-break:clone; -webkit-box-decoration-break:clone }
.prose a code { color:inherit }
.prose .terminal { margin-block:24px; color:var(--text) }
.prose .terminal pre { white-space:pre-wrap; overflow:auto; tab-size:4; line-height:1.6 }
.prose .terminal code { display:block; font:inherit; overflow-wrap:anywhere }
.prose li+li { margin-top:8px }
.prose ol { list-style:none; padding-left:0 }
.prose ol>li { position:relative; padding-left:44px; min-height:28px }
.prose ol>li+li { margin-top:20px }
.prose ol>li::before { content:counter(list-item); position:absolute; top:0; left:0; width:28px; height:28px;
  display:grid; place-items:center; background:var(--raised); color:var(--text); border:1px solid var(--border); font:400 1.5rem/1 var(--font-display) }
.prose blockquote { border-left:2px solid var(--edge) }
.prose .needs,.prose .callout { position:relative; margin-block:24px }
.prose .needs { color:var(--muted) }
.prose .callout { padding:16px 16px 16px 48px; border:1px solid var(--border); background:var(--info-soft); color:var(--edge-strong); --ink:var(--info) }
.prose .result { background:var(--success-soft); --ink:var(--success) }
.prose .careful { background:var(--warning-soft); --ink:var(--warning) }
.prose .callout strong:first-child,.prose .result>strong:first-of-type { color:var(--ink) }
.prose .callout>svg { position:absolute; left:16px; top:20px; color:var(--ink) }
.needs svg { position:absolute; left:-28px; top:4px }
@media (width < 1024px) { .needs svg { display:none } }
.prose .callout>svg+p { margin:0 }
.doc-table { overflow-x:auto; max-width:100%; margin-block:24px; overscroll-behavior-inline:contain }
.doc-table table { width:100%; border-collapse:collapse; text-align:left; font-size:.9375rem; line-height:1.6 }
.doc-table :is(td,th) { min-width:9rem; padding:12px 16px; vertical-align:top; border:1px solid var(--border) }
.doc-table th { background:var(--surface); color:var(--text); font-weight:600 }
.doc-pager,.prose #next+ul { display:grid; gap:16px; grid-template-columns:repeat(auto-fit,minmax(min(100%,12rem),1fr)); padding:0; list-style:none }
.doc-pager { margin-top:56px; padding-top:32px; border-top:1px solid var(--border) }
.doc-pager a,.prose #next+ul>li { position:relative; padding:20px; margin:0; background:var(--card); color:var(--muted);
  border:1px solid var(--card-edge); text-decoration:none; line-height:1.5 }
.doc-pager a { display:grid; align-content:start; gap:8px }
.doc-pager a:last-child { text-align:right; justify-items:end }
.doc-pager span { display:flex; align-items:center; gap:8px }
.doc-pager strong,.prose #next+ul a { color:var(--text); font:400 1.75rem/1 var(--font-display); text-decoration:none }
.prose #next+ul a { display:block; margin-bottom:8px }
.prose #next+ul a::after { content:""; position:absolute; inset:0 }
.prose #next+ul a:focus-visible { outline:none }
.prose #next+ul a:focus-visible::after { outline:2px solid var(--focus); outline-offset:2px }
.doc-pager a:is(:hover,:focus-visible),.prose #next+ul>li:is(:hover,:focus-within) { border-color:var(--card-edge-hover) }
.improve { color:var(--muted); margin-top:16px }
.improve:is(:hover,:focus-visible) { color:var(--text) }
@media (width < 700px) {
  .doc-start { padding-top:32px }
  .doc-start section { margin-top:48px }
  .doc-intro p { font-size:1.0625rem; line-height:1.6 }
  .site .reader-friend { display:none }
  .topics,.doc-pager { grid-template-columns:minmax(0,1fr) }
  .dev-links { display:grid; gap:4px }
  .dev-links h2 { margin-bottom:12px }
  .site .prose h1 { font-size:3rem }
  .site .prose h2 { font-size:2.25rem }
  .prose h1+p { font-size:1.125rem; line-height:1.6 }
  .prose ol>li { padding-left:36px }
  .prose ol>li>.terminal { margin-left:-36px }
  .site .prose .ui-pane-bar { flex-wrap:wrap; padding:8px 12px }
  .site .prose [data-copy] { min-height:44px; margin-left:auto }
  .prose [data-copy-status]:empty { display:none }
  .prose [data-copy-status] { order:1; flex-basis:100%; margin-left:0 }
  .doc-search kbd { display:none }
  [data-found] { width:100% }
}
@media print {
  .site :is(.doc-side,.doc-toc,.doc-search,.doc-pager,.improve,.shore,.reader-friend,.prose [data-copy]) { display:none!important }
  .site :is(.doc-start,.doc-layout) { inline-size:100% }
  .doc-layout,.doc-table { display:block; width:100%; padding:0; overflow:visible }
  .prose .terminal pre { overflow:visible; white-space:pre-wrap }
  .prose .callout { border-color:currentColor }
  .needs svg { display:none }
  .doc-table :is(th,td) { min-width:0 }
  .doc-table table { table-layout:fixed }
  .prose :is(h1,h2,h3,h4) { break-after:avoid }
  .prose :is(tr,.callout),.topic,.evening li { break-inside:avoid }
  .site .prose :target { outline:none }
  .doc-start :is(.topics,.evening) { grid-template-columns:repeat(2,minmax(0,1fr)); gap:16px }
  .doc-start .topics .topic { grid-column:auto }
}
"#;
