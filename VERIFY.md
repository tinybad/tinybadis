# tinybadis Windows 预览版验证记录

上游基线为 565ff13b8bfd952a52273e4dd40dc9fe6580d4fa。使用 Rust 1.100.1 在 Linux 交叉编译 Windows x64 GNU 开发构建，去掉调试符号，未启用发布优化。

## 实际结果

- Rust 定向测试 23/23 通过。运行环境为 Linux，使用 Redis 7.2.7，命令为 sh qa/run-local.sh。测试使用产品中的预算、诊断、文本分析及新协议链接解析模块。网络部分使用测试用 RESP 客户端，不覆盖桌面端的整个连接栈。
- 独立实例写入 order:1 到 order:10000。低负载模式下两个并发扫描按同一连接的预算串行，COUNT 限制为 100，合计耗时至少 250 毫秒。另一个均衡模式的任务从游标 0 开始，逐轮执行 SCAN MATCH，游标归零后去重，全部 10000 个键逐项匹配。本次两组任务共 22 次 SCAN。不同运行的分桶和退避时间可能变化。
- 本地三主节点集群写入 36 个带哈希标签的 Key。均衡预算 500 分给三个主节点，测试任务向每个主节点发一条 COUNT 166 的 SCAN，对照 CLUSTER KEYSLOT，36 项均与采样算法一致。各主节点 SCAN 的拒绝与失败计数均为 0。
- 其他检查含高基数前缀分组、集中到期分散模型、容量趋势、计数器重置、跨节点同 ID 隔离、过期快照、错误降速、模式影响提示、字段差异和 tinybadis 链接。
- PE 文件检查确认机器码 0x8664、Windows GUI 子系统、应用清单、产品名、原始文件名、版本和图标组。逐个核对 7 份嵌入图标数据与源 ICO 一致。

## 未验证范围

没有 Windows 主机，未验证桌面启动、着色器实际渲染、界面交互或 Windows 原生 MSVC 构建脚本。未进行哨兵切换、长时间压测或上游功能回归。样本结果不构成生产延迟、容量或准确率保证。应用为无签名预览。

## 测试日志

```text
running 23 tests
test budget::tests::backoff_and_hysteresis ... ok
test budget::tests::isolation_and_fanout ... ok
test deep_link::tests::parses_open_with_slash_and_empty_target ... ok
test deep_link::tests::detects_zedis_scheme_case_insensitively ... ok
test deep_link::tests::parses_standard_deep_link ... ok
test deep_link::tests::parses_web_query_variants ... ok
test deep_link::tests::rejects_missing_server_and_invalid_db ... ok
test deep_link::tests::rejects_embedded_credentials_and_secrets ... ok
test deep_link::tests::round_trips_special_characters_and_utf8 ... ok
test failed_scan_reduces_budget ... ok
test insights::tests::burst_and_slots ... ok
test insights::tests::churn_and_counter_reset ... ok
test insights::tests::client_deltas ... ok
test insights::tests::isolation ... ok
test insights::tests::linear_growth ... ok
test integration::cluster_budget_and_slot_attribution ... ok
test integration::comparable_samples ... ok
test high_cardinality_and_missing_keys ... ok
test integration::redis_budget ... ok
test lab::tests::field_delta ... ok
test lab::tests::impact ... ok
test stale_client_sample_and_node_isolation ... ok
test integration::cursor_completes_without_skips ... ok

test result: ok. 23 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.81s

   Doc-tests tinybadis_checks

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

17849 cmdstat_scan:calls=22,usec=10408,usec_per_call=473.09,rejected_calls=0,failed_calls=0
17850 cmdstat_scan:calls=1,usec=43,usec_per_call=43.00,rejected_calls=0,failed_calls=0
17851 cmdstat_scan:calls=1,usec=12,usec_per_call=12.00,rejected_calls=0,failed_calls=0
17852 cmdstat_scan:calls=1,usec=13,usec_per_call=13.00,rejected_calls=0,failed_calls=0

```
