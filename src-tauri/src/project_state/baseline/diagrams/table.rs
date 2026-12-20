//! A handoff table needs explicit source, payload and destination columns.
//! Do not infer a transport from a component/dependency or feature matrix.
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Field {
    From,
    To,
    Data,
    Condition,
}
use Field::*;

fn heading(raw: &str) -> Option<Field> {
    Some(match raw.trim_matches('*').to_ascii_lowercase().as_str() {
        "来源" | "来自" | "发起方" | "发出方" | "发送方" | "生产者" | "上游" | "来源模块" | "source" | "sender" | "producer" | "from" => {
            From
        }
        "目标" | "去向" | "接收方" | "消费者" | "下游" | "接收模块" | "receiver" | "consumer" | "to" | "destination" | "target" => {
            To
        }
        "数据" | "消息" | "事件" | "内容" | "传递内容" | "载荷" | "payload" | "data" | "event" | "message" => Data,
        "条件" | "触发条件" | "条件说明" | "when" | "condition" | "trigger" => Condition,
        _ => return None,
    })
}

#[derive(Default)]
pub(super) struct Transfers {
    start: usize,
    columns: Vec<Field>,
    graph: Graph,
    invalid: bool,
}

impl Transfers {
    pub(super) fn row(&mut self, raw: &str, n: usize) {
        if self.invalid {
            return;
        }
        let cells = raw.trim_matches('|').split('|').map(str::trim).collect_vec();
        if self.start == 0 {
            self.start = n;
            self.columns = cells.iter().filter_map(|s| heading(s)).collect();
            self.invalid = self.columns.len() != cells.len()
                || self.columns.len() > 4
                || ![From, To, Data].iter().all(|key| self.columns.iter().filter(|k| k == &key).count() == 1)
                || self.columns.len() == 4 && !self.columns.contains(&Condition);
            return;
        }
        if self.columns.len() != cells.len() || n > self.start + 64 {
            self.invalid = true;
            return;
        }
        if n == self.start + 1 {
            self.invalid = !cells.iter().all(|v| {
                let s = v.trim_matches(':');
                s.len() >= 3 && s.chars().all(|c| c == '-')
            });
            return;
        }
        let field = |key| self.columns.iter().position(|k| *k == key).and_then(|i| name(cells[i]));
        let (Some(from), Some(data), Some(to)) = (field(From), field(Data), field(To)) else {
            self.invalid = true;
            return;
        };
        let message = if self.columns.contains(&Condition) {
            let Some(when) = field(Condition) else {
                self.invalid = true;
                return;
            };
            format!("{when} · {data}")
        } else {
            data
        };
        self.graph.connect(&from, &to, &message, self.start, n);
    }

    pub(super) fn finish(&mut self, file: &Source, title: &str, out: &mut Vec<Route>) {
        if self.start > 0 {
            if !self.invalid && out.len() < MAX_ROUTES {
                self.graph.write(&file.path, &name(title).unwrap_or_else(|| "模块间的数据传递".into()), self.start, out);
            }
            *self = Self::default();
        }
    }
}
