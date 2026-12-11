//! The traffic page: four totals over an adapter rail and one bar chart per
//! time dimension.
//!
//! The page reads the ledger itself, at most once every [`REFRESH`], and keeps
//! the result in [`TrafficState`]. Drawing never touches the disk.
use super::*;

use argus_view_logic::traffic::{self, Bucket, Group, Page as TrafficData, Selection};
use gpui_kit::gpui::ScrollHandle;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a read of the ledger stands before it is read again.
const REFRESH: Duration = Duration::from_secs(30);
/// Height of one chart card's plot area, px.
const PLOT: f32 = 104.;
/// Gap between bars inside a chart, px.
const BAR_GAP: f32 = 2.;
/// Width of the adapter rail, px.
const RAIL: f32 = 232.;

/// What the page remembers between frames.
pub(in crate::frontend) struct TrafficState {
    data: Option<Arc<TrafficData>>,
    read_at: Option<Instant>,
    /// The rail entry the charts show.
    pub(in crate::frontend) selected: Selection,
    /// Reading the folder failed; the page says so instead of showing zeros.
    failed: bool,
    /// The charts' scroll position (scrollbar).
    scroll: ScrollHandle,
}

impl Default for TrafficState {
    fn default() -> Self {
        Self {
            data: None,
            read_at: None,
            selected: Selection::Physical,
            failed: false,
            scroll: ScrollHandle::new(),
        }
    }
}

impl TrafficState {
    /// Whether a read is due: the ledger changes while Argus runs.
    fn stale(&self) -> bool {
        self.read_at
            .is_none_or(|at| at.elapsed() >= REFRESH)
    }
}

impl Desktop {
    /// The traffic page's content: totals, rail and charts, or the empty state.
    pub(in crate::frontend) fn traffic_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.traffic_refresh();
        let Some(data) = self.traffic.data.clone() else {
            return div().flex_1().into_any_element();
        };
        let body = if data.empty {
            self.traffic_empty(cx)
        } else {
            let rail = self.traffic_rail(&data, cx);
            let charts = self.traffic_charts(&data, window, cx);
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .gap(px(12.))
                .child(rail)
                .child(charts)
                .into_any_element()
        };
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .px(px(12.))
            .pb(px(12.))
            .gap(px(12.))
            .child(self.traffic_cards(&data))
            .child(body)
            .into_any_element()
    }

    /// Reads the ledger when the last read is stale. A failure leaves the last
    /// good page up and marks the state, rather than clearing it.
    fn traffic_refresh(&mut self) {
        if !self.traffic.stale() && self.traffic.data.is_some() {
            return;
        }
        self.traffic.read_at = Some(Instant::now());
        let dir = self.host.history_dir().read().clone();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        match argus_core::traffic::read(&dir, 0, now) {
            Ok(ledger) => {
                self.traffic.data = Some(Arc::new(traffic::page(&ledger, now)));
                self.traffic.failed = false;
            }
            Err(error) => {
                argus_core::diagnostics::warn(
                    "traffic ledger",
                    &format!("history folder unreadable: {error}"),
                );
                self.traffic.failed = true;
            }
        }
    }

    /// The four figures: today, this week, this month, this year.
    fn traffic_cards(&self, data: &TrafficData) -> AnyElement {
        let p = self.nav.palette;
        let units = crate::frontend::units::ByteUnit::current();
        let totals = data.totals;
        let cards = [
            ("traffic.card.today", totals.today, totals.partial[0]),
            ("traffic.card.week", totals.week, totals.partial[1]),
            ("traffic.card.month", totals.month, totals.partial[2]),
            ("traffic.card.year", totals.year, totals.partial[3]),
        ];
        div()
            .flex()
            .flex_wrap()
            .gap(px(12.))
            .children(cards.map(|(key, value, partial)| {
                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .flex_1()
                    .min_w(px(150.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.stroke)
                    .bg(p.layer)
                    .child(
                        div()
                            .text_size(theme::font(12.))
                            .text_color(p.muted)
                            .child(label(key)),
                    )
                    .child(
                        div()
                            .text_size(theme::font(22.))
                            .font_weight(theme::LABEL_WEIGHT)
                            .text_color(p.ink)
                            .child(units.size(value as f64)),
                    );
                if partial {
                    card = card.child(
                        div()
                            .text_size(theme::font(11.))
                            .text_color(p.faint)
                            .child(label("traffic.chart.partial")),
                    );
                }
                card
            }))
            .into_any_element()
    }

    /// The adapter rail: the physical aggregate first, then every adapter,
    /// then the imported days.
    fn traffic_rail(&self, data: &TrafficData, cx: &mut Context<Self>) -> AnyElement {
        let p = self.nav.palette;
        let units = crate::frontend::units::ByteUnit::current();
        let selected = self.traffic.selected;
        let mut list = div().flex().flex_col().gap(px(1.)).w(px(RAIL)).flex_shrink_0();
        let mut last_group = None;
        for (index, row) in data.rows.iter().enumerate() {
            // A heading before each new group, except the physical aggregate,
            // which is first and needs none.
            if last_group != Some(row.group) {
                last_group = Some(row.group);
                let heading = match row.group {
                    Group::Physical => Some("traffic.rail.physical"),
                    Group::PhysicalNic | Group::OtherNic => Some("traffic.rail.network"),
                    Group::VirtualNic => Some("traffic.rail.virtual"),
                    Group::Imported => Some("traffic.rail.imported"),
                };
                if let Some(key) = heading
                    && index != 0
                {
                    list = list.child(
                        div()
                            .px(px(10.))
                            .pt(px(8.))
                            .pb(px(2.))
                            .text_size(theme::font(11.))
                            .text_color(p.faint)
                            .child(label(key)),
                    );
                }
            }
            let name = match row.group {
                Group::Physical => label("traffic.rail.physical"),
                Group::Imported => label("traffic.rail.trafficMonitor"),
                _ => row.name.clone(),
            };
            let total = units.size(row.year_total as f64);
            let is_selected = row.selection == selected;
            let selection = row.selection;
            list = list.child(
                div()
                    .id(SharedString::from(format!("traffic-row-{index}")))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(5.))
                    .relative()
                    .cursor_pointer()
                    .when(is_selected, |d| d.bg(p.hover_strong))
                    .when(!is_selected, |d| d.hover(move |s| s.bg(p.hover)))
                    .when(row.group == Group::VirtualNic, |d| d.text_color(p.muted))
                    .when(row.group != Group::VirtualNic, |d| d.text_color(p.ink))
                    .child(
                        div()
                            .w(px(3.))
                            .h(px(14.))
                            .rounded(px(2.))
                            .when(is_selected, |d| d.bg(p.accent))
                            .when(!is_selected, |d| d.bg(gpui_kit::gpui::transparent_black())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::font(13.))
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(theme::font(11.))
                            .text_color(p.muted)
                            .child(total),
                    )
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.traffic.selected = selection;
                        cx.notify();
                    })),
            );
        }
        div()
            .w(px(RAIL))
            .flex_shrink_0()
            .h_full()
            .min_h_0()
            .rounded(px(8.))
            .border_1()
            .border_color(p.stroke)
            .bg(p.layer)
            .p(px(6.))
            .overflow_hidden()
            .child(list)
            .into_any_element()
    }

    /// The four charts of the selected rail entry, in a scrolling column.
    fn traffic_charts(
        &self,
        data: &TrafficData,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let index = data
            .rows
            .iter()
            .position(|row| row.selection == self.traffic.selected)
            .unwrap_or(0);
        let series = &data.series[index];
        let units = crate::frontend::units::ByteUnit::current();
        let mut column = div().flex().flex_col().gap(px(10.)).flex_1().min_w_0();
        for (title, buckets) in [
            ("traffic.chart.hours", &series.hours),
            ("traffic.chart.days", &series.days),
            ("traffic.chart.months", &series.months),
            ("traffic.chart.years", &series.years),
        ] {
            column = column.child(self.traffic_chart(title, buckets, window, cx));
        }
        let _ = units;
        div()
            .id("traffic-charts")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.traffic.scroll)
            .pr(px(scrollbar::SIZE))
            .child(column)
            .child(scrollbar::scrollbar(
                "traffic-scrollbar",
                &self.traffic.scroll,
                self.nav.palette.dark,
            ))
            .into_any_element()
    }

    /// One chart: its head, the bars, and three labels along the axis.
    fn traffic_chart(
        &self,
        title: &'static str,
        buckets: &[Bucket],
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.nav.palette;
        let units = crate::frontend::units::ByteUnit::current();
        let total: u64 = buckets.iter().map(Bucket::total).sum();
        let most = buckets.iter().map(Bucket::total).max().unwrap_or(0).max(1);
        let mut plot = div()
            .flex()
            .items_end()
            .gap(px(BAR_GAP))
            .h(px(PLOT))
            .w_full();
        for bucket in buckets {
            let total = bucket.total();
            let height = (total as f32 / most as f32) * PLOT;
            let send = if total == 0 {
                0.
            } else {
                height * (bucket.tx as f32 / total as f32)
            };
            let receive = (height - send).max(0.);
            let mut bar = div()
                .flex()
                .flex_col()
                .justify_end()
                .flex_1()
                .h(px(PLOT))
                .min_w(px(1.));
            if bucket.gap() {
                // Nothing observed: a short rule where the bar would be.
                bar = bar.child(div().h(px(1.)).w_full().bg(p.stroke));
            } else {
                bar = bar
                    .child(
                        div()
                            .w_full()
                            .h(px(send))
                            .when(send > 0., |d| {
                                d.rounded_t(px(2.)).bg(p.network.opacity(0.45))
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(receive))
                            .when(receive > 0., |d| {
                                d.when(send == 0., |d| d.rounded_t(px(2.)))
                                    .bg(p.network)
                            }),
                    );
            }
            plot = plot.child(bar);
        }
        let labels = axis_labels(buckets);
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(p.stroke)
            .bg(p.layer)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme::font(13.))
                            .text_color(p.ink)
                            .child(label(title)),
                    )
                    .child(
                        div()
                            .text_size(theme::font(12.))
                            .text_color(p.muted)
                            .child(units.size(total as f64)),
                    ),
            )
            .child(plot)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(theme::font(11.))
                    .text_color(p.faint)
                    .children(labels.map(|text| div().child(text))),
            )
            .into_any_element()
    }

    /// What the page shows before anything was recorded.
    fn traffic_empty(&mut self, _cx: &mut Context<Self>) -> AnyElement {
        let p = self.nav.palette;
        let mut box_ = div()
            .flex()
            .flex_1()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(
                div()
                    .text_size(theme::font(14.))
                    .text_color(p.ink)
                    .child(label("traffic.empty")),
            )
            .child(
                div()
                    .text_size(theme::font(12.))
                    .text_color(p.muted)
                    .child(label("traffic.emptyHint")),
            );
        if self.traffic.failed {
            box_ = box_.child(
                div()
                    .text_size(theme::font(12.))
                    .text_color(p.danger)
                    .child(label("traffic.readFailed")),
            );
        }
        box_.into_any_element()
    }
}

/// Three axis labels: the first, middle and last bucket.
fn axis_labels(buckets: &[Bucket]) -> [String; 3] {
    let text = |bucket: &Bucket| match (bucket.stamp.month, bucket.stamp.day, bucket.stamp.hour) {
        (_, 0, _) => tr!("traffic.label.year", year = bucket.stamp.year),
        (_, _, 0) if bucket.stamp.day == 0 => {
            tr!("traffic.label.month", month = bucket.stamp.month, year = bucket.stamp.year)
        }
        (_, _, hour) if hour > 0 || bucket.stamp.day > 0 => {
            tr!("traffic.label.dayTime", month = bucket.stamp.month, day = bucket.stamp.day, hour = hour)
        }
        _ => String::new(),
    };
    match buckets.len() {
        0 => [String::new(), String::new(), String::new()],
        1 => [
            text(&buckets[0]),
            String::new(),
            String::new(),
        ],
        _ => [
            text(&buckets[0]),
            text(&buckets[buckets.len() / 2]),
            text(&buckets[buckets.len() - 1]),
        ],
    }
}