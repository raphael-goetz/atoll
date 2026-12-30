//! Joining edits the proxy's published listing. An arbitrary draft or
//! alternate environment must never be presented as its live input.

use dioxus::prelude::*;

use super::{Kind, Page, no_check, no_name, screen};
use crate::{
    Route,
    integrations::settings::joining::{listing_example, listing_target},
    kraken::{Cms, environment_label},
};

pub(super) const LISTING: Kind = Kind {
    schema: "atoll.server_list",
    page: entry,
    check: no_check,
    name: no_name,
    shown: &[],
    more: &[],
    technical: &["/locales", "/refresh_ticks", "/normal", "/maintenance"],
};

pub(super) const GREETING: Kind = Kind {
    schema: "atoll.motd",
    page: entry,
    check: no_check,
    name: no_name,
    shown: &[],
    more: &[],
    technical: &["/locales", "/refresh_ticks", "/lines", "/maintenance"],
};

fn entry(page: Page) -> Element {
    rsx! { ServerList {page} }
}

#[component]
fn ServerList(page: Page) -> Element {
    let cms = use_context::<Cms>();
    let target = listing_target(&cms.session.catalog.read());
    let family = page.form.def.id().to_owned();
    let greeting = family == GREETING.schema;
    let route = Route::JoiningSettings {
        network: Some(cms.network.to_string()),
    };
    rsx! {
        aside {class:"ce-preview-column k-stack",aria_label:"Server list preview",
            {listing_example(&family,page.payload.clone())}
            p {class:"ui-field-help","This version with example player counts."}
            screen::Saved {page:page.clone()}
        }
        section {class:"kr-stack",aria_label:"Server list settings",
            h3 {"What players see in the server list"}
            if greeting{
                p {"Players see this greeting only when there is no server listing. Changing the name in Joining creates or updates the listing and keeps the greeting."}
            }
            if let Some(environment)=target{
                p {"Joining starts from the published server list in {environment_label(environment)}. Change the name, second line and picture there."}
                if page.saved.staged || cms.environment()!=environment{
                    p {class:"ui-field-help","Opening Joining leaves this entry as it is. To edit this version, use technical details."}
                }
                Link {id:"kr-open-joining",to:route,"Settings → Joining"}
            }else{
                p {"Ask a network administrator for access to the server list in Settings → Joining."}
            }
        }
    }
}
