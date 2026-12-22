// tinybadis: local diagnostics projected from existing samples.
use super::*;
use crate::connection::{
    budget::{self, Mode},
    get_servers,
};
use crate::insights::{self, MIB, Point};
use gpui_kit::component::ActiveTheme;

#[derive(Default)]
pub(super) struct Studio {
    pub open: bool,
    pub history: Option<Vec<RedisMetrics>>,
    page: usize,
    focus: Option<i64>,
    extra: usize,
}
impl Studio {
    pub fn reset_range(&mut self) {
        self.history = None;
        self.focus = None;
    }
}
pub(super) fn tr(cx: &App, zh: &'static str, en: &'static str) -> &'static str {
    if cx.global::<ZedisGlobalStore>().read(cx).locale().starts_with("zh") {
        zh
    } else {
        en
    }
}
fn point(m: &RedisMetrics) -> Point {
    Point {
        ts: m.timestamp_ms,
        used: m.used_memory,
        ops: m.instantaneous_ops_per_sec,
        clients: m.connected_clients,
        blocked: m.blocked_clients,
        lag: m.latency_ms,
        accepted: m.total_connections_received,
        evicted: m.evicted_keys,
        rejected: m.rejected_connections,
        cpu: m.used_cpu_sys + m.used_cpu_user,
        hits: m.keyspace_hits,
        misses: m.keyspace_misses,
    }
}
fn stamp(ts: i64) -> SharedString {
    format_timestamp_ms_as(ts, "%m-%d %H:%M:%S")
}
fn mb(n: u64) -> String {
    format!("{:.2} MiB", n as f64 / MIB)
}
fn percent(n: Option<f64>) -> String {
    n.map(|v| format!("{v:.1}%")).unwrap_or_else(|| "—".into())
}
fn advice(k: &str, cx: &App) -> &'static str {
    match k {
        "eviction" => tr(
            cx,
            "淘汰计数上升 · 对照内存上限和淘汰策略",
            "Evictions increased · inspect maxmemory and eviction policy",
        ),
        "capacity" => tr(
            cx,
            "达到当前内存上限的 85% · 检查增长前缀",
            "≥85% of current memory limit · inspect prefix growth",
        ),
        "churn" => tr(
            cx,
            "新建连接激增 · 检查重连和连接池",
            "Connection surge · check retries and pool reuse",
        ),
        "rejected" => tr(
            cx,
            "拒绝连接增加 · 检查 maxclients",
            "New rejected connections · check maxclients",
        ),
        "blocked" => tr(
            cx,
            "存在阻塞连接 · 排除正常队列等待",
            "Blocked clients · check for intentional blocking reads",
        ),
        _ => tr(
            cx,
            "探测耗时 ≥30 ms · 对照网络和慢日志",
            "Probe ≥30 ms · compare network and slow log",
        ),
    }
}
#[derive(Default)]
struct Report(Vec<(String, String)>);
impl Report {
    fn line(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.0.push((name.into(), value.into()))
    }
    fn text(&self) -> String {
        self.0
            .iter()
            .map(|(name, value)| format!("{name}    {value}"))
            .collect::<Vec<_>>()
            .join("\n")
    }
}
impl ZedisMetrics {
    fn replay(&self, p: &[Point], i: usize, r: &mut Report, cx: &App) {
        let t = |z, e| tr(cx, z, e);
        let Some(m) = p.get(i) else {
            r.line(
                t("无样本", "No samples"),
                t("只显示已记录数据，请尝试其他时间范围", "Choose a recorded interval"),
            );
            return;
        };
        let state = self.server_state.read(cx);
        let limit = state.redis_info().map_or(0, |x| x.meta.maxmemory);
        let prev = i.checked_sub(1).and_then(|i| p.get(i));
        let reading = insights::read(prev, m, limit);
        r.line(
            format!("{}  ·  {}/{}", stamp(m.ts), i + 1, p.len()),
            format!(
                "{}  {} / 100   ·   {} ms   ·   {} OPS   ·   {}",
                t("规则评分", "Health"),
                100 - reading.risk,
                m.lag,
                m.ops,
                mb(m.used)
            ),
        );
        r.line(
            t("连接 / 阻塞", "Clients / blocked"),
            format!(
                "{} / {}     CPU {}     {} {}",
                m.clients,
                m.blocked,
                percent(reading.cpu),
                t("区间命中率", "Interval hits"),
                percent(reading.hit)
            ),
        );
        if let Some(a) = prev {
            r.line(
                t("与前一帧比较", "Since previous"),
                format!(
                    "{:+.2} MiB    {:+} OPS    {:+} {}   ·   {:.1} s",
                    (m.used as f64 - a.used as f64) / MIB,
                    m.ops as i128 - a.ops as i128,
                    m.clients as i128 - a.clients as i128,
                    t("连接", "clients"),
                    (m.ts - a.ts) as f64 / 1000.
                ),
            );
        }
        for key in reading.symptoms {
            r.line(t("排查建议", "Inspect"), advice(key, cx));
        }
        let mut slow: Vec<_> = state
            .slow_logs()
            .iter()
            .filter(|log| log.timestamp.abs_diff(m.ts / 1000) <= 5)
            .collect();
        slow.sort_by_key(|l| std::cmp::Reverse(l.duration));
        r.line(
            t("慢日志 ±5 秒", "Slow log ±5 s"),
            format!(
                "{} · {}",
                slow.len(),
                t(
                    "仅当前缓存，关联不代表因果",
                    "Available entries only, correlation is not causality"
                )
            ),
        );
        for l in slow.into_iter().take(5) {
            let cmd = l.args.first().map(String::as_str).unwrap_or("—");
            r.line(
                stamp(l.timestamp.saturating_mul(1000)).to_string(),
                format!(
                    "{}   {:.2} ms   {}",
                    cmd,
                    l.duration.as_secs_f64() * 1000.,
                    l.client_name.as_deref().unwrap_or("—")
                ),
            );
        }
        let window = &p[..=i];
        if let Some(f) = insights::forecast(window, limit) {
            r.line(
                t("容量趋势", "Growth"),
                format!(
                    "{:+.2} MiB/h   R² {:.2}    {} {}",
                    f.slope,
                    f.r2,
                    t("按当前上限预计剩余", "Time to current limit"),
                    f.hours.map(|h| format!("{h:.1} h")).unwrap_or_else(|| "—".into())
                ),
            );
        } else {
            r.line(
                t("容量趋势", "Growth"),
                t(
                    "需要至少 6 个样本且跨度 ≥5 分钟，建议选 24 小时",
                    "Need ≥6 samples over ≥5 min. Try 24h.",
                ),
            );
        }
        r.line(
            t("异常时间线", "Signals"),
            t(
                "最近 8 个异常样本 · 聚合 CPU 可超过 100%",
                "Last 8 flagged samples · CPU may exceed 100%",
            ),
        );
        for (a, b) in window
            .windows(2)
            .rev()
            .filter_map(|w| {
                let s = insights::read(Some(&w[0]), &w[1], limit);
                (s.risk > 0).then_some((&w[1], s))
            })
            .take(8)
        {
            r.line(
                stamp(a.ts).to_string(),
                format!(
                    "{} ms    {} OPS    {}    {}",
                    a.lag,
                    a.ops,
                    mb(a.used),
                    b.symptoms.join(" + ")
                ),
            );
        }
    }

    fn reports(&self, points: &[Point], i: usize, cx: &App) -> Report {
        let t = |z, e| tr(cx, z, e);
        let mut r = Report::default();
        let db = self.server_state.read(cx).db();
        let id = &self.server_id;
        let (clients, nodes, scans) = insights::snapshot(id, db);
        match self.studio.page {
            0 => self.replay(points, i, &mut r, cx),
            1 => {
                r.line(
                    t("实例快照", "Fleet"),
                    t(
                        "只读本地缓存 · 未采集的实例不发起连接",
                        "Existing samples only · no new connections",
                    ),
                );
                let mut fleet: Vec<_> = get_servers()
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|s| {
                        let m = get_metrics_cache().latest_metrics(&s.id)?;
                        Some((s.name, m))
                    })
                    .collect();
                fleet.sort_by_key(|(_, m)| std::cmp::Reverse(m.latency_ms));
                for (name, m) in fleet.iter().take(40) {
                    r.line(
                        name,
                        format!(
                            "{}   {} OPS    {} ms    {} {}   ·   {}",
                            mb(m.used_memory),
                            m.instantaneous_ops_per_sec,
                            m.latency_ms,
                            m.connected_clients,
                            t("连接", "clients"),
                            stamp(m.timestamp_ms)
                        ),
                    );
                }
                if fleet.is_empty() {
                    r.line("—", t("暂无已采集实例", "No sampled servers"));
                }
                r.line(
                    t("当前主节点", "Current masters"),
                    t("按本次心跳统计 · 内存 / 上限", "Latest heartbeat · memory / limit"),
                );
                for n in nodes.iter().take(24) {
                    r.line(
                        &n.name,
                        format!(
                            "{} / {}     {} OPS",
                            mb(n.used),
                            if n.limit > 0 { mb(n.limit) } else { "—".into() },
                            n.ops
                        ),
                    );
                }
                if nodes.len() > 1 {
                    let target = nodes.len() + 1 + self.studio.extra;
                    let total = nodes.iter().map(|n| n.used as f64).sum::<f64>();
                    let avg = total / target as f64;
                    let max_load = nodes.iter().map(|n| n.ops).max().unwrap_or_default();
                    let ops: f64 = nodes.iter().map(|n| n.ops as f64).sum();
                    if ops > 0. {
                        r.line(
                            t("最忙节点 / 均值", "Busiest vs mean"),
                            format!(
                                "{:.2}×   ·   {} OPS",
                                max_load as f64 * nodes.len() as f64 / ops,
                                max_load
                            ),
                        );
                    }
                    let excess = nodes.iter().map(|n| (n.used as f64 - avg).max(0.)).sum::<f64>();
                    r.line(
                        t("扩容预演", "Expansion"),
                        format!(
                            "{} → {}    {} {}    {} {}",
                            nodes.len(),
                            target,
                            t("目标均值", "Target mean"),
                            mb(avg as u64),
                            t("超出目标总量", "Excess"),
                            mb(excess as u64)
                        ),
                    );
                    r.line(
                        t("假设", "Model"),
                        t(
                            "按内存等分，未考虑固定开销或槽位约束。不会迁移数据",
                            "Even used memory, ignoring fixed overhead and slots. No migration.",
                        ),
                    );
                }
            }
            2 => {
                if clients.at == 0 {
                    r.line(
                        t("等待连接快照", "No snapshot"),
                        t(
                            "先打开客户端页面刷新两次，再查看这里",
                            "Refresh Clients twice, then return here",
                        ),
                    );
                } else {
                    r.line(
                        stamp(clients.at * 1000).to_string(),
                        t(
                            "按客户端名聚合，未命名按 IP。排除本客户端",
                            "By client name or IP · own connections excluded",
                        ),
                    );
                    r.line(
                        t("解读", "Coverage"),
                        t(
                            "仅计算 5 分钟内两次均存在且提供计数器的连接，— 表示缺失",
                            "Rates require counters on matching clients within 5 min. — means unavailable.",
                        ),
                    );
                    let mut slow = std::collections::HashMap::<String, (usize, f64)>::new();
                    for event in self.server_state.read(cx).slow_logs() {
                        let label = event
                            .client_name
                            .as_ref()
                            .filter(|s| !s.is_empty())
                            .cloned()
                            .or_else(|| {
                                event
                                    .client_addr
                                    .as_deref()?
                                    .rsplit_once(':')
                                    .map(|(ip, _)| format!("IP {ip}"))
                            });
                        if let Some(label) = label {
                            let totals = slow.entry(label).or_default();
                            totals.0 += 1;
                            totals.1 += event.duration.as_secs_f64() * 1000.;
                        }
                    }
                    let mut apps: Vec<_> = clients.apps.iter().collect();
                    apps.sort_by_key(|(_, a)| std::cmp::Reverse(a.connections));
                    for (name, a) in apps.into_iter().take(20) {
                        let rate = if a.matched == 0 {
                            "—".into()
                        } else {
                            format!(
                                "{:.1} OPS  {:.1} KiB/s  ({}/{})",
                                a.commands as f64 / a.seconds as f64,
                                a.tx as f64 / 1024. / a.seconds as f64,
                                a.matched,
                                a.connections
                            )
                        };
                        r.line(
                            name,
                            format!(
                                "{} {}   ·   {}   ·   omem {}",
                                a.connections,
                                t("连接", "clients"),
                                rate,
                                mb(a.out)
                            ),
                        );
                        let mut tips = vec![];
                        if let Some((n, ms)) = slow.get(name) {
                            tips.push(format!("{} {n} / {ms:.1} ms", t("缓存慢日志", "Cached slow log")));
                        }
                        if a.idle >= 5 && a.idle * 5 >= a.connections * 4 {
                            tips.push(
                                t("≥80% 空闲半小时，检查最小空闲数", "≥80% idle 30m, check pool minimum").to_string(),
                            );
                        }
                        if a.young >= 20 && a.young * 2 >= a.connections {
                            tips.push(t("大量新连接，检查重试", "Many new clients, inspect retries").to_string());
                        }
                        if a.out >= 8 * 1024 * 1024 {
                            tips.push(t("检查慢消费者", "Check slow consumers").to_string());
                        }
                        r.line(
                            format!(
                                "↳ {} {} / {} {}",
                                a.idle,
                                t("空闲", "idle"),
                                a.blocked,
                                t("阻塞", "blocked")
                            ),
                            tips.join(" · "),
                        );
                    }
                }
            }
            3 => {
                let Some(s) = scans.front() else {
                    r.line(
                        format!("DB {db}"),
                        t(
                            "请先完成一次在线内存分析，结果仅在本次会话保留",
                            "Run live Memory Analysis first. Results are session-only.",
                        ),
                    );
                    return r;
                };
                r.line(
                    format!("DB {db}  ·  {}", stamp(s.at * 1000)),
                    format!(
                        "{} {:.1}%   ·   {} keys   ·   {}   ·   {} {}",
                        t("采样", "Sample"),
                        100. * s.ratio,
                        s.total.keys,
                        mb(s.total.bytes),
                        s.total.permanent,
                        t("永久", "permanent")
                    ),
                );
                r.line(
                    t("集中到期", "Expiry peaks"),
                    t(
                        "采集时未来 24 小时 · 每 5 分钟的样本数，非请求量",
                        "24h from sampling · sample counts per 5 min, not request rates",
                    ),
                );
                let mut peaks: Vec<_> = s.expiry.iter().collect();
                peaks.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
                if let Some((_, max)) = peaks.first() {
                    r.line(
                        t("随机延后预演", "Jitter model"),
                        format!(
                            "{} → {}   ·   +0…30 min   ·   {}",
                            max,
                            s.jitter.values().max().unwrap_or(&0),
                            t("峰值估算，不写入", "Simulated peak, no writes")
                        ),
                    );
                }
                for (time, n) in peaks.iter().take(5) {
                    r.line(
                        stamp(**time * 300000).to_string(),
                        format!("{} keys   {:.1}%", n, **n as f64 * 100. / s.total.keys.max(1) as f64),
                    );
                }
                if let Some((slot, size)) = s.slots.iter().max_by_key(|(k, v)| (**v, **k)) {
                    r.line(
                        t("样本最大槽", "Largest sampled slot"),
                        format!(
                            "#{slot}    {}   ·   {:.1}%    CRC16",
                            mb(*size),
                            100. * *size as f64 / s.total.bytes.max(1) as f64
                        ),
                    );
                }
                if let Some(old) = scans.get(1) {
                    r.line(
                        t("前缀增长估算", "Prefix estimates"),
                        format!(
                            "{} → {}   ·   {}",
                            stamp(old.at * 1000),
                            stamp(s.at * 1000),
                            t("抽样波动可能很大", "Sampling noise may be high")
                        ),
                    );
                    for (name, growth) in s.growth(old).into_iter().take(10) {
                        r.line(name, format!("{growth:+.2} MiB"));
                    }
                } else {
                    r.line(
                        t("前缀对比", "Compare"),
                        t("再次完成在线分析后查看增长", "Complete another live scan for deltas"),
                    );
                }
            }
            _ => {
                let b = budget::policy(id);
                let (count, ms) = b.limits();
                r.line(
                    t("共享扫描预算", "Shared SCAN budget"),
                    t(
                        "同实例的树、内存分析、内容搜索和模式扫描共享队列",
                        "One server queue for the tree, memory, value and pattern scans",
                    ),
                );
                r.line(
                    t("当前限制", "Current limits"),
                    format!(
                        "COUNT ≈ {count} · ≥ {ms} ms · ≤ {} {}",
                        b.page_rounds(),
                        t("轮 / 树分页", "rounds per tree page")
                    ),
                );
                r.line(
                    t("本进程累计", "Session totals"),
                    format!("{} {}    {} keys", b.rounds, t("轮", "rounds"), b.returned),
                );
                r.line(
                    t("最近一次", "Last round"),
                    format!("{} ms    ·    {} / 2", b.last_ms, b.pressure),
                );
                r.line(
                    t("自动降速", "Backoff"),
                    t(
                        "扫描耗时 ≥30 / 100 ms 分级降速。低于 15 ms 逐级恢复",
                        "Back off at 30 / 100 ms, recover below 15 ms",
                    ),
                );
                r.line(
                    t("边界", "Scope"),
                    t(
                        "COUNT 是提示值。每个活跃主节点至少分配 1，后续数据管道和 CLI 不计入",
                        "COUNT is a hint, ≥1 per active master. Pipelines and CLI excluded.",
                    ),
                );
            }
        }
        r
    }
    pub(super) fn render_studio(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let page = self.studio.page;
        let points: Vec<_> = if page != 0 {
            vec![]
        } else if self.range == MetricsRange::Live {
            get_metrics_cache()
                .list_metrics(&self.server_id)
                .iter()
                .map(point)
                .collect()
        } else {
            self.studio
                .history
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(point)
                .collect()
        };
        let end = points.len().saturating_sub(1);
        let i = self
            .studio
            .focus
            .map(|ts| points.partition_point(|p| p.ts < ts).min(end))
            .unwrap_or(end);
        let report = self.reports(&points, i, cx);
        let export = report.text();
        let mut tabs = h_flex().gap_1().flex_wrap().items_center();
        let labels = [
            ("tb-time", "故障回看", "Replay"),
            ("tb-fleet", "多实例", "Fleet"),
            ("tb-apps", "应用与连接池", "Pools"),
            ("tb-ttl", "缓存风险", "Expiry"),
            ("tb-scan", "扫描预算", "SCAN"),
        ];
        for (ix, (id, zh, en)) in labels.into_iter().enumerate() {
            tabs = tabs.child(
                Button::new(id)
                    .small()
                    .ghost()
                    .label(tr(cx, zh, en))
                    .selected(ix == page)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.studio.page = ix;
                        cx.notify();
                    })),
            );
        }
        tabs = tabs.child(
            Button::new("tb-report")
                .small()
                .outline()
                .label(tr(cx, "复制报告", "Copy report"))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(export.clone()))
                })),
        );
        let mut controls = h_flex().gap_2().items_center().flex_wrap();
        if page == 0 && !points.is_empty() {
            let peak = points
                .iter()
                .enumerate()
                .max_by_key(|(_, p)| p.lag)
                .map(|(i, _)| i)
                .unwrap_or(end);
            for (id, zh, en, pos) in [
                ("tb-prev", "上一帧", "Previous", Some(i.saturating_sub(1))),
                ("tb-next", "下一帧", "Next", Some((i + 1).min(end))),
                ("tb-peak", "定位延迟峰值", "Peak latency", Some(peak)),
                ("tb-live", "末帧", "Latest", None),
            ] {
                let ts = pos.map(|j| points[j].ts);
                controls = controls.child(Button::new(id).small().outline().label(tr(cx, zh, en)).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.studio.focus = ts;
                        cx.notify();
                    }),
                ));
            }
            let values = points.iter().map(|p| p.lag as f64).collect();
            controls = controls.child(
                div()
                    .w(px(140.))
                    .h(px(28.))
                    .child(crate::views::make_sparkline(Arc::new(values), cx.theme().chart_2)),
            );
        } else if page == 4 {
            let current = budget::policy(&self.server_id);
            for (id, zh, en, mode) in [
                ("tb-quiet", "低负载", "Quiet", Mode::Quiet),
                ("tb-balanced", "均衡", "Balanced", Mode::Balanced),
                ("tb-fast", "高速", "Fast", Mode::Fast),
            ] {
                controls = controls.child(
                    Button::new(id)
                        .small()
                        .outline()
                        .label(tr(cx, zh, en))
                        .selected(mode == current.mode)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            budget::set_mode(&this.server_id, mode);
                            cx.notify();
                        })),
                );
            }
        } else if page == 1 {
            for (n, id) in ["tb-one", "tb-two", "tb-three"].into_iter().enumerate() {
                controls = controls.child(
                    Button::new(id)
                        .small()
                        .outline()
                        .label(format!("+{} {}", n + 1, tr(cx, "主节点预演", "masters")))
                        .selected(n == self.studio.extra)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.studio.extra = n;
                            cx.notify();
                        })),
                );
            }
        }
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let secondary = theme.secondary;
        let id = [
            "tb-replay-list",
            "tb-fleet-list",
            "tb-apps-list",
            "tb-risk-list",
            "tb-budget-list",
        ][page];
        let body = v_flex()
            .w_full()
            .children(report.0.into_iter().enumerate().map(|(row, (name, value))| {
                h_flex()
                    .gap_3()
                    .w_full()
                    .px_3()
                    .py_2()
                    .items_center()
                    .text_sm()
                    .when(row == 0, |f| f.bg(secondary).font_semibold())
                    .when(row > 0, |f| f.border_b_1().border_color(border))
                    .child(
                        div()
                            .w(px(172.))
                            .flex_shrink_0()
                            .overflow_hidden()
                            .child(Label::new(name).text_ellipsis()),
                    )
                    .child(div().flex_1().min_w_0().child(value))
            }));
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .p_3()
            .gap_3()
            .child(tabs)
            .child(controls)
            .when(page != 0, |v| {
                v.child(div().text_xs().text_color(muted).child(tr(
                    cx,
                    "当前会话快照 · 顶部时间范围仅用于故障回看",
                    "Session snapshot · range applies to Replay only",
                )))
            })
            .child(div().id(id).flex_1().min_h_0().w_full().overflow_y_scroll().child(body))
            .into_any_element()
    }
}
