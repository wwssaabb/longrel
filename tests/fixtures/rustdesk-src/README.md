# rustdesk-src 测试夹具

`tests/display-topology-chain.cjs` 静态链路验证所需的 5 个 RustDesk 上游源文件快照
（原 `vendor/rustdesk-old/` 旧克隆，2026-12-28 P2-28 清理时抽出）：

- `src/server.rs`
- `src/server/display_service.rs`
- `src/flutter.rs`
- `src/client/io_loop.rs`
- `flutter/lib/models/model.dart`

仅用于 Read-only 源码断言；不参与构建。若上游升级导致断言失效，再从对应版本重新同步
这 5 个文件即可。
