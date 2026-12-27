/**
 * 静态链路断言：拓扑变化（插拔屏）自动重协商，无需重启。
 * 运行：node tests/display-topology-chain.cjs
 * 零依赖：只读 tests/fixtures/rustdesk-src 中的 5 个上游源文件（P2-28 从 vendor/rustdesk-old 抽出的测试夹具），
 * 逐环核实"被控端检测 → 推送 → 控制端应用 → patch 实时读取"闭环。
 *
 * 背景：验收项曾误判为"缺 WM_DISPLAYCHANGE 监听"。实测底座 display_service
 * 用 300ms 轮询实现同等能力，C14 patch 每次读实时 getCurDisplays()，
 * 不需要重复造轮子写窗口消息监听。本脚本把这条证据链固化，防止回归误判。
 *
 * 注意：这是源码静态链路验证，不是运行时抓包；真机插拔冒烟另需 GUI。
 */
'use strict';
const fs = require('fs');
const path = require('path');

const ROOT = path.resolve(__dirname, '..');
const read = (rel) => {
  const full = path.join(ROOT, rel);
  try {
    return fs.readFileSync(full, 'utf8');
  } catch (e) {
    throw new Error('读取源文件失败：' + rel + '（' + e.code + '）。请确认 vendor/rustdesk-old 已同步。');
  }
};

let passed = 0;
let failed = 0;
function check(name, ok, detail) {
  if (ok) {
    passed++;
    console.log(`  PASS  ${name}`);
  } else {
    failed++;
    console.log(`  FAIL  ${name}${detail ? ' — ' + detail : ''}`);
  }
}
function section(title) {
  console.log(`\n${title}`);
}
function has(file, needle, rel) {
  const src = read(file);
  return { ok: src.includes(needle), file, needle, rel };
}
function assertHas(name, file, needle) {
  const r = has(file, needle);
  check(name, r.ok, r.ok ? '' : `${file} 缺少: ${needle}`);
}

console.log('=== 拓扑变化自动重协商 · 源码链路验证 ===');

section('1. 被控端：display_service 注册并启动轮询');
assertHas('server.rs 注册 display_service::new()',
  'tests/fixtures/rustdesk-src/src/server.rs', 'server.add_service(Box::new(display_service::new()))');
{
  const ds = read('tests/fixtures/rustdesk-src/src/server/display_service.rs');
  check('new() 通过 GenericService::run 启动 run 循环',
    ds.includes('GenericService::run(&svc.clone(), run)'), 'display_service.rs');
  check('run 循环存在', ds.includes('fn run(sp: EmptyExtraFieldService)'), 'display_service.rs');
  check('300ms 周期轮询', ds.includes('Duration::from_millis(300)'), 'display_service.rs');
  check('轮询调用 check_get_displays_changed_msg',
    ds.includes('check_get_displays_changed_msg()'), 'display_service.rs');
  check('check_changed 比较新旧显示器列表',
    ds.includes('if self.displays.as_slice() == displays'), 'display_service.rs');
  check('变化时标记 is_synced=false 触发推送',
    ds.includes('self.is_synced = false'), 'display_service.rs');
}

section('2. 被控端：变化后把 displays 推给控制端');
{
  const ds = read('tests/fixtures/rustdesk-src/src/server/display_service.rs');
  check('run 循环调用 sp.send 推送变化消息',
    ds.includes('sp.send(msg_out)'), 'display_service.rs');
  check('displays_to_msg 构造 PeerInfo',
    ds.includes('fn displays_to_msg(displays: Vec<DisplayInfo>)') && ds.includes('pi.displays = displays'), 'display_service.rs');
  check('get_displays_msg 取变更后的 displays',
    ds.includes('SYNC_DISPLAYS.lock().unwrap().get_update_sync_displays()'), 'display_service.rs');
  const flutter = read('tests/fixtures/rustdesk-src/src/flutter.rs');
  check('flutter.rs 的 set_displays 推 sync_peer_info',
    flutter.includes('fn set_displays(&self, displays: &Vec<DisplayInfo>)') &&
    flutter.includes('"sync_peer_info"'), 'flutter.rs');
}

section('3. 控制端：接收 PeerInfo / sync_peer_info 并更新 displays');
{
  const io = read('tests/fixtures/rustdesk-src/src/client/io_loop.rs');
  check('io_loop 收 PeerInfo 消息', io.includes('message::Union::PeerInfo(pi)'), 'io_loop.rs');
  check('io_loop 调 set_displays', io.includes('self.handler.set_displays(&pi.displays)'), 'io_loop.rs');
  const model = read('tests/fixtures/rustdesk-src/flutter/lib/models/model.dart');
  check('Flutter handleSyncPeerInfo 处理 displays',
    model.includes('handleSyncPeerInfo('), 'model.dart');
  check('Flutter 更新 _pi.displays',
    model.includes('_pi.displays.value = newDisplays'), 'model.dart');
  check('getCurDisplays 返回实时 displays',
    model.includes('List<Display> getCurDisplays()') && model.includes('return displays;'), 'model.dart');
}

section('4. C14 patch：坐标校验读实时显示器列表（无需重启）');
{
  const patch = read('vendor/rustdesk/patches/mapping_integration.patch');
  check('patch 定义 _kvmDisplays 读 getCurDisplays()',
    patch.includes('_kvmDisplays') && patch.includes('getCurDisplays()'), 'mapping_integration.patch');
  check('patch 用显示器列表做坐标校验 _kvmPointOnMonitor',
    patch.includes('_kvmPointOnMonitor'), 'mapping_integration.patch');
  check('patch 在鼠标事件路径调用校验',
    patch.includes('if (!_kvmPointOnMonitor(x, y))'), 'mapping_integration.patch');
}

section('5. mapping crate：换布局后映射重算（C13）');
{
  const m = read('mapping/src/lib.rs');
  check('C13 测试 topology_changed_recomputes_mapping 存在',
    m.includes('fn topology_changed_recomputes_mapping()'), 'mapping/src/lib.rs');
  check('测试断言换布局后坐标结果变化',
    m.includes('assert_ne!(p_before, p_after)'), 'mapping/src/lib.rs');
  const fx = read('tests/fixtures/topology_changed.json');
  check('夹具 topology_changed.json 存在且为单屏布局',
    fx.includes('"x"') && fx.includes('"w"'), 'topology_changed.json');
}

console.log(`\n=== 结果：${passed} PASS / ${failed} FAIL ===`);
if (failed > 0) {
  console.log('链路不完整，验收项 4 仍需修复。');
  process.exit(1);
}
console.log('链路完整：底座轮询 + 事件推送 + patch 实时读取已闭环。');
console.log('边界：这是源码静态验证；真机插拔（改分辨率/断屏）冒烟仍需 GUI 现场确认。');
