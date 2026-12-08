// i18n 键完整性校验：zh 与 en 必须互为全量覆盖且无空串。
// 运行：npm run test（Node >= 22.18 原生剥离 TS 类型）。
import { en, zh } from "../src/i18n/dict.ts";

const zhKeys = Object.keys(zh);
const enKeys = Object.keys(en);

const missingInEn = zhKeys.filter((k) => !(k in en));
const missingInZh = enKeys.filter((k) => !(k in zh));
const empty = zhKeys.filter(
  (k) => !String(zh[k] ?? "").trim() || !String(en[k] ?? "").trim(),
);

if (missingInEn.length || missingInZh.length || empty.length) {
  console.error("i18n FAIL");
  if (missingInEn.length) console.error("missing in en:", missingInEn);
  if (missingInZh.length) console.error("missing in zh:", missingInZh);
  if (empty.length) console.error("empty values:", empty);
  process.exit(1);
}
console.log(`i18n OK: ${zhKeys.length} keys, zh/en complete`);