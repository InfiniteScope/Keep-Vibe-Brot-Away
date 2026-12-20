//! A review question needs a concrete failure, evidence for asking it, and
//! an observable pass condition. Never interpolate a local title, path,
//! command, source excerpt or model response into the QQ projection.
use super::*;

records! { view derive(Clone, Debug, PartialEq, Eq)
    pub(crate) struct Focus {
        #[serde(skip)] pub rank: u8,
        pub question: String, pub fact: String, pub risk: String, pub check: String,
    }
}

impl Focus {
    pub(crate) fn new(rank: u8, question: impl Into<String>, fact: impl Into<String>, risk: &str, check: &str) -> Self {
        Self { rank, question: question.into(), fact: fact.into(), risk: risk.into(), check: check.into() }
    }
}

impl Item {
    pub(crate) fn priority(&self) -> u8 {
        self.focus().map_or(20, |f| f.rank)
    }

    pub(crate) fn focus(&self) -> Option<Focus> {
        use Kind::*;
        let make = |rank, question: &str, fact: &str, risk: &str, check: &str| Focus::new(rank, question, fact, risk, check);
        Some(match self.kind {
            Automation => return actions::focus(&self.title),
            Scenario => return rust_tests::focus(&self.title),
            Timing => return behavior::focus(&self.sources),
            RecipientRecheck => make(
                0,
                "旧的好友校验改了，谁能拦住发往未绑定账号的回复？",
                "私聊发送仍使用来信人的号码。原先发送前的好友比对已无法在原位置确认。",
                "校验可能移到了上游。只测本人能收到回复，无法证明其他人会被拒绝。",
                "让模拟的非绑定好友直接走到发送前一步。应拒绝发送，且不能向任何人发出简报。再用绑定好友验证只回复一次。",
            ),
            SkippedTests => make(
                1,
                "测试变绿了，原来会失败的用例还在跑吗？",
                "test 脚本原先会运行测试，现在直接返回成功。",
                "如果没有其他测试步骤，构建可能在一个用例也没跑的情况下通过。",
                "在隔离分支让一条旧用例故意失败。看完整流水线有没有执行它，并在发布前停下。",
            ),
            Publish => make(
                1,
                "下一次发版，会把原本禁止发布的包也发出去吗？",
                "同名包的清单撤掉了禁止发布的设置。",
                "如果流水线会批量发布，这个包可能进入发布清单。没有证据表明已经发布。",
                "只生成待发布包清单，别上传。内部包应不在清单里。若要公开，先核对包名和目标仓库。",
            ),
            PrivateRecipient => make(
                2,
                "解绑时还在排队的「详情1」，会发给谁？",
                "接收私信和发送回复时都会核对好友号。",
                "排队时有权限，发送时可能已解绑。只核对这两个号码，无法证明旧请求已取消。",
                "模拟甲的请求排队，改绑乙后再放行。甲、乙都不应收到这条旧详情，乙也不能沿用甲的编号。",
            ),
            AccountSwitch => make(
                4,
                "机器人换号了，原来的好友还能查到旧项目吗？",
                "重连时会核对机器人号。",
                "如果连接没断，换号就未必会触发重连校验。",
                "保持测试连接，让新机器人号转来原好友的查询。不得返回项目内容。再以新号重连，应提示账号不符。",
            ),
            ReadingFilter => make(
                4,
                "关掉学习内容后，旧目录还能读到它吗？",
                "学习记录由阅读设置决定是否可见。",
                "新目录里看不到它，不代表旧编号也失效。已发出的副本还可能保留。",
                "用虚构的学习记录拿到一个编号，再关闭学习内容并保存。用旧编号查详情，不应返回正文或换成另一条记录。",
            ),
            Visibility => make(
                5,
                "连着项目 A，只改项目 B，A 会多出一张变更卡吗？",
                "会话列表可以显示其他目录的任务状态。",
                "如果显示范围和采集范围混在一起，另一个项目的改动会被记到当前项目。",
                "连接 A，打开跨目录显示，只在 B 改一个可识别的开关。B 应有活动状态，A 的卡片和简报数量都不应增加。",
            ),
            ReplyOrder => make(
                3,
                "手机漏收第 2 页，再翻页会跳过哪几条？",
                "机器人收到发送成功的回执就更新页码。手机未必已显示这一页。",
                "再发「下一页」可能从第 7 条开始，漏掉第 4～6 条。",
                "用 7 条记录模拟漏收。发「重发本页」应看到第 4～6 条，且「详情4」与第 4 条一致。",
            ),
            TypeGate => make(
                7,
                "代码有类型错误时，打包还会被拦住吗？",
                "打包脚本原先先做类型检查，现在只执行打包。",
                "能产出安装包不代表类型正确。还需要确认发布流程里有没有独立的类型检查。",
                "用一个能被打包工具解析、但类型不匹配的样例验证发布流程。它应在上传产物前失败，并报出这个错误。",
            ),
            Script => {
                let (_, (name, subject, _), verb) =
                    self.entries().find(|(_, _, verb)| *verb == "移除").or_else(|| self.entries().find(|(_, _, verb)| *verb == "修改"))?;
                let removed = verb == "移除";
                let question = if removed {
                    format!("删了 {name}，还有哪一步在用旧入口？")
                } else {
                    format!("同一条 {name} 指令，改完还检查原来的目标吗？")
                };
                let (risk, check) = match (removed, name) {
                    (true, _) => (
                        "仍然调用旧名字的自动化流程会在这一步中断。",
                        "在构建配置和提交钩子里找旧名字。每个调用点都应改到存在的入口，或已明确移除。",
                    ),
                    (_, "test") => {
                        ("命令成功也可能只是少跑了一组用例。", "对比新旧版本实际执行的套件和跳过数。用一条原先能失败的样例确认它仍会被执行。")
                    }
                    (_, "build") => (
                        "脚本返回成功，发布流程仍可能从旧目录拿到上一次的产物。",
                        "用干净的输出目录构建。核对上传路径、产物版本和本次生成时间。",
                    ),
                    (_, "dev" | "start") => {
                        ("自动启动可能指向不同的服务或端口。", "用原来的启动方式启动测试环境，核对实际监听端口，并走一次原来的健康检查。")
                    }
                    _ => ("原先会拦住的错误可能不再阻止合并。", "用一份已知不合格的样例复查。自动检查应失败，并指向这份样例。"),
                };
                Focus::new(if removed { 4 } else { 9 }, question, format!("{subject}入口 {name} 已{verb}。"), risk, check)
            }
            Stream => make(
                8,
                "同一段回复分两次到达，会漏行或出现乱码吗？",
                "新增了检查流式响应完整性的断言。",
                "一次读完整段能通过，跨块的汉字和同一块里的第二行仍可能丢失。",
                "让一个汉字的字节跨两块，第二块再放两行。逐行比对整段读取结果，文字和行数都应一致。",
            ),
            Display => make(
                10,
                "两个项目都叫 api，列表刷新后还分得清谁在跑吗？",
                "会话列表可以用路径最后一级作为文件夹名。",
                "不同路径会显示同一个名字。若只靠行号区分，任务结束或排序变化后就可能认错。",
                "同时运行 A/api 和 B/api，让其中一个先结束。剩下的任务应能认出原项目，界面不应暴露完整路径。",
            ),
            Action => make(
                12,
                "没作答就看解析，会被算成答对一次吗？",
                "练习允许直接查看答案和依据。",
                "展示答案和提交答案是两件事，混用会让学习记录失真。",
                "记下答题次数，直接看解析后退出。次数应不变，重新打开时不应出现已选答案。",
            ),
            _ => return None,
        })
    }
}

impl Page {
    pub(crate) fn present(&mut self) {
        self.items.sort_by_cached_key(Item::priority);
        self.focus = self.items.iter().map(Item::focus).collect();
    }
}
