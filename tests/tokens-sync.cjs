/**
 * P2-21：设计令牌单一来源校验。
 * `design/tokens.css` 是唯一规范源，`ui/tokens.css` 与 `ui-product/tokens.css` 必须逐字节一致。
 * 运行：node tests/tokens-sync.cjs
 */
'use strict';
const fs = require('fs');
const path = require('path');

const ROOT = path.resolve(__dirname, '..');
const canonicalRel = 'design/tokens.css';
const canonical = fs.readFileSync(path.join(ROOT, canonicalRel), 'utf8');
const copies = ['ui/tokens.css', 'ui-product/tokens.css'];

let failed = 0;
for (const rel of copies) {
  const src = fs.readFileSync(path.join(ROOT, rel), 'utf8');
  const ok = src === canonical;
  console.log(`${ok ? '  PASS  ' : '  FAIL  '}${rel}${ok ? '' : ` 与 ${canonicalRel} 不一致`}`);
  if (!ok) failed++;
}

console.log(`\n=== tokens 同步：${copies.length - failed} PASS / ${failed} FAIL ===`);
if (failed > 0) {
  console.log('请先修改 design/tokens.css，再同步复制到两个前端目录。');
  process.exit(1);
}
