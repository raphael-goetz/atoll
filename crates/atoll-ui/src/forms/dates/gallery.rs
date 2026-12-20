use super::*;
use crate::{FormSection, Spinner};

#[component]
pub(in crate::forms) fn DateExamples() -> Element {
    use ControlSize::{Large, Medium, Small};
    let today = CivilDate {
        year: 2028,
        month: 2,
        day: 18,
    };
    let start = CivilDate { day: 26, ..today };
    let end = start.shift_weekday(7);
    let rules = DateRules {
        min: Some(today.first().shift_weekday(3)),
        max: Some(end.shift_weekday(7)),
        disabled_dates: vec![today.shift_weekday(-4), today.shift_weekday(1)],
        week_start: WeekStart::Monday,
    };
    rsx! {
        FormSection { id: "forms-dates", title: "Dates and times",
            description: "Plan the next map release. Underlined dates mark today. Crossed-out dates are unavailable.",
            div { class: "ui-form-wide",
                DateRangePicker { id: "forms-release-window", label: "Preview window", today,
                    value: DateRange::new(start, end), rules: rules.clone(), on_change: |_| {} }
            }
            div { class: "ui-stack",
                DatePicker { id: "forms-date-open", label: "Release date", today,
                    value: "2028-02-26", rules: rules.clone(), initial_open: true, on_edit: |_| {} }
            }
            div { class: "ui-stack",
                Calendar { id: "forms-week-sunday", label: "Week starting Sunday", today,
                    value: start, rules: DateRules { week_start: WeekStart::Sunday, ..rules.clone() }, on_change: |_| {} }
                TimeField { id: "forms-clock-readonly", label: "Local start", value: "15:30", read_only: true, on_edit: |_| {} }
                DatePicker { id: "forms-day-readonly", label: "Map freeze", value: "2028-02-24", today, read_only: true, on_edit: |_| {} }
            }
            div { class: "ui-stack",
                Calendar { id: "forms-week-monday", label: "Week starting Monday", today,
                    value: start, rules: rules.clone(), on_change: |_| {} }
                TimeField { id: "forms-clock-step", label: "Reminder", step: 5, value: "15:25", on_edit: |_| {} }
            }
            for (key, title, size, state) in [
                ("small", "Small", Small, ""),
                ("medium", "Medium", Medium, ""),
                ("large", "Large", Large, ""),
                ("hover", "Hover", Medium, "ui-preview-hover"),
                ("focus", "Focus", Medium, "ui-preview-focus"),
                ("press", "Pressed", Medium, "ui-preview-press"),
                ("empty", "Empty", Medium, ""),
                ("error", "Error", Medium, ""),
                ("disabled", "Disabled", Medium, ""),
                ("loading", "Loading", Medium, ""),
            ] {
                {
                    let loading = key == "loading";
                    let disabled = key == "disabled" || loading;
                    let empty = key == "empty" || loading;
                    let invalid = key == "error";
                    let correction = invalid.then(|| "Choose a future date.".to_string());
                    rsx! {
                        div { key: "{key}", class: "ui-stack {state}", aria_busy: loading.then_some("true"),
                            h4 { "{title}" }
                            if loading { Spinner { label: "Loading availability" } }
                            DatePicker { id: "forms-day-{key}", label: "Opening day", size, disabled, today,
                                value: if empty { "" } else if invalid { "2028-02-30" } else { "2028-02-26" },
                                rules: rules.clone(), on_edit: |_| {} }
                            TimeField { id: "forms-clock-{key}", label: "Opening time", size, disabled, step: 15,
                                value: if empty { "" } else if invalid { "15:33" } else { "15:30" }, on_edit: |_| {} }
                            Calendar { id: "forms-cal-{key}", label: "Rehearsal", size, disabled, today,
                                value: (!empty).then_some(if invalid { today.shift_weekday(-2) } else { start }),
                                rules: rules.clone(), error: correction.clone(), on_change: |_| {} }
                            DateRangePicker { id: "forms-range-{key}", label: "Event dates", size, disabled, today,
                                value: (!empty).then_some(if invalid { DateRange::new(today.shift_weekday(-2), today) } else { DateRange::new(start, end) }),
                                rules: rules.clone(), error: correction, on_change: |_| {} }
                        }
                    }
                }
            }
        }
    }
}
