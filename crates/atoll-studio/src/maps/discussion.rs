//! Comments are revision-local and never enter a marker draft or release.
use super::*;
use atoll_types::{Plan, Timestamp};
use atoll_ui::{
    ControlSize, Divider,
    page::{Ago, CopyField, Details},
};

#[derive(Deserialize)]
struct Note {
    author: String,
    at: Timestamp,
    text: String,
}

#[derive(Deserialize)]
struct Thread {
    id: u32,
    dimension: String,
    position: [i32; 3],
    notes: Vec<Note>,
    resolved: Option<(String, Timestamp)>,
}

fn valid_comment(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 1024 && !text.contains(char::is_control)
}

#[component]
pub(super) fn Threads(
    selection: Selection,
    dimension: String,
    picked: Option<[i32; 3]>,
    on_locate: EventHandler<(String, [i32; 3])>,
) -> Element {
    let session = use_context::<Session>();
    let feedback = try_consume_context::<crate::actions::Feedback>();
    let destination = selection.route(session.network, None);
    let target = selection.input();
    let mut threads = use_resource(move || {
        let target = target.clone();
        async move {
            control::list::<Thread>(&(session.client)(), "map.comments", target)
                .await
                .map_err(|error| failure(session, error))
        }
    });
    let mut reply = use_signal(|| None::<u32>);
    let mut text = use_signal(String::new);
    let mut pending = use_signal(|| false);
    let mut review = use_signal(|| None::<(Plan, Value, String)>);
    let mut notice = use_signal(String::new);
    let writable = allowed(session, "map.comment");
    let plan = use_callback(move |(change, label): (Value, String)| {
        if *pending.peek() || !session.connected() {
            return;
        }
        let input = json!({"target":selection.input(),"change":change});
        pending.set(true);
        notice.set(String::new());
        spawn(async move {
            match (session.client)().plan("map.comment", &input).await {
                Ok(plan) => review.set(Some((plan, input, label))),
                Err(e) => notice.set(failure(session, e)),
            }
            pending.set(false);
        });
    });
    let apply = move |_| {
        let Some((approved, input, _)) = review() else {
            return;
        };
        if *pending.peek() || !session.connected() {
            return;
        }
        let destination = destination.clone();
        pending.set(true);
        spawn(async move {
            match (session.client)()
                .confirm(&approved.digest)
                .apply::<Value>("map.comment", &input, approved.plan_id, None)
                .await
            {
                Ok(_) => {
                    if let Some(feedback) = feedback {
                        feedback.saved("Updated the discussion.", destination);
                    }
                    review.set(None);
                    reply.set(None);
                    if input["change"]["action"] != "resolve" {
                        text.set(String::new());
                    }
                    notice.set("Discussion updated.".into());
                    threads.restart();
                }
                Err(e) => {
                    if !e.retryable || e.code == atoll_types::ErrorCode::Conflict {
                        review.set(None);
                    }
                    notice.set(failure(session, e));
                }
            }
            pending.set(false);
        });
    };
    let busy = pending() || review.read().is_some();
    let blocked = busy || !session.connected();
    let items = threads.read();
    rsx! {
        section {class:"ui-stack",aria_label:"Review threads",
            Button {label:"Refresh comments",size:ControlSize::Small,disabled:busy,on_press:move |_|threads.restart()}
            match items.as_ref() {
                None=>rsx! {Spinner {label:"Reading comments…"}},
                Some(Err(message))=>rsx!{ p {role:"alert","{message}"} },
                Some(Ok(list))=>rsx!{
                    if list.is_empty() {p {class:"ui-pane-meta","No comments on this revision."}}
                    for item in list {
                        div {key:"{item.id}",class:"ui-stack",
                            Divider {decorative:true}
                            p { "{item.dimension} · {item.position:?}" }
                            for note in &item.notes {
                                div {
                                    p { "{note.text}" }
                                    p { class:"ui-caption", "Posted " Ago { at:note.at.to_string() } }
                                }
                            }
                            Details { label:"People in this thread",
                                CopyField { label:"Thread", value:item.id.to_string(), compact:true }
                                for (i,note) in item.notes.iter().enumerate() {
                                    CopyField { label:"Author of comment {i+1}", value:note.author.clone(), compact:true }
                                }
                                if let Some((person,_)) = &item.resolved {
                                    CopyField { label:"Resolved by", value:person.clone(), compact:true }
                                }
                            }
                            div {class:"ui-row",
                                Button {label:"Go to thread {item.id}",size:ControlSize::Small,on_press:{
                                    let dest=(item.dimension.clone(),item.position);
                                    move |_|on_locate.call(dest.clone())
                                }}
                                if let Some((_,at)) = &item.resolved {
                                    span { class:"ui-caption", "Resolved " Ago { at:at.to_string() } }
                                } else if writable {
                                    Button {label:"Reply",size:ControlSize::Small,disabled:busy,on_press:{
                                        let id=item.id;
                                        move |_|reply.set(Some(id))
                                    }}
                                    Button {label:"Resolve",size:ControlSize::Small,disabled:blocked,on_press:{
                                        let id=item.id;
                                        move |_|plan.call((json!({"action":"resolve","thread":id}),format!("Resolve thread {id}")))
                                    }}
                                }
                            }
                        }
                    }
                    if writable && review.read().is_none() {
                        if let Some(id)=reply() {
                            p {"Replying to thread {id}"}
                            Button {label:"Cancel reply",size:ControlSize::Small,disabled:busy,on_press:move |_|reply.set(None)}
                        } else if picked.is_none() {
                            p {class:"ui-pane-meta","Pick an exact block to start a discussion."}
                        }
                        if reply().is_some() || picked.is_some() {
                            TextField {id:"review-text",label:"Comment",value:text(),read_only:pending(),on_edit:move |v|text.set(v),
                                error:(!text.read().is_empty() && !valid_comment(&text.read())).then(||"Write one line of up to 1,024 bytes.".to_owned())}
                            if !text.read().is_empty(){ p {class:"ui-caption", role:"status", "This comment hasn’t been posted."} }
                            Button {label:"Review comment",size:ControlSize::Small,disabled:blocked || !valid_comment(&text.read()),
                                on_press:move |_| {
                                    if let Some(thread)=reply() {
                                        plan.call((json!({"action":"reply","thread":thread,"text":text()}),format!("Reply to thread {thread}")));
                                    } else if let Some(position)=picked {
                                        plan.call((json!({"action":"start","dimension":dimension,"position":position,"text":text()}),format!("Comment at {dimension} {position:?}")));
                                    }
                                }}
                        }
                    }
                }
            }
            if let Some((plan, input, label)) = review() {
                if !notice.read().is_empty() {
                    crate::console::RetryReview { message: notice(),
                        on_review: move |_| notice.set(String::new()), on_cancel: move |_| review.set(None) }
                } else {
                    crate::confirm::Confirm {
                        action: label, plan, scope: map_scope(session, "Comments"),
                        sentences: input["change"]["text"].as_str().map(str::to_owned).into_iter().collect::<Vec<_>>(),
                        connected: session.connected(), pending: pending().then(|| "Saving".to_string()),
                        on_confirm: apply, on_cancel: move |_| review.set(None),
                    }
                }
            }
            if !notice.read().is_empty() {p {role:"status","{notice}"}}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_match_the_single_line_byte_limit() {
        assert!(valid_comment(&"é".repeat(512)));
        assert!(!valid_comment(&"é".repeat(513)));
        assert!(!valid_comment("  "));
        assert!(!valid_comment("one\ntwo"));
    }
}
