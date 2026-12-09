# -*- coding: utf-8 -*-
"""飞书多维表格（Bitable）→ CogMem 业务本体连接器（可重复集成）。

把一套 Bitable ERP 的表结构同步进 CogMem 的业务本体（world_objects / world_links）：
  - 每张表        → 一个 ObjectSchema（name=table_id 稳定键，display_name=中文表名）
  - 每个字段      → 一个 FieldSchema（类型映射；select 类带 enum_values）
  - 链接字段(18/21)→ 一条 LinkSchema（from=本表，to=property.table_id 目标表）

只读结构元数据（表名/字段名/类型/链接目标/记录计数），绝不读取或外泄记录值。
凭据从 gitignored 的 .feishu-cred 读取，永不回显。

用法：
  python scripts/feishu-bitable-sync.py --cogmem-home ~/.cogmem-iso          # 读 runtime.json 拿端口+admin token
  python scripts/feishu-bitable-sync.py --port 63385 --token cgm_xxx          # 显式指定
  python scripts/feishu-bitable-sync.py --dry-run                             # 只构建+打印映射，不 POST
  python scripts/feishu-bitable-sync.py --schema-cache .tmp-bitable-schema.json --dry-run  # 用缓存离线构建
"""
import argparse, json, os, sys, urllib.request, urllib.error, urllib.parse
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

BASE = "https://open.feishu.cn"
DEFAULT_APP_TOKEN = "LIrNbE6Ekapw8us85tOcbn8dnic"   # 用户的 ERP 多维表格
DEFAULT_SYSTEM_ID = "feishu-bitable-erp"

# Bitable 字段类型码 → CogMem FieldSchema.field_type（飞书文档口径）
FTYPE = {1:"text",2:"number",3:"select",4:"multi_select",5:"date",7:"checkbox",
         11:"person",13:"phone",15:"url",17:"attachment",18:"link",19:"lookup",
         20:"formula",21:"bidirect_link",22:"location",23:"chat",
         1001:"created_time",1002:"modified_time",1003:"created_by",1004:"modified_by",
         1005:"autonumber"}
LINK_TYPES = {18, 21}          # SingleLink / DuplexLink → world_links
SELECT_TYPES = {3, 4}          # 单选/多选 → 带 enum_values


# ── 凭据 / HTTP ───────────────────────────────────────────────────────────

def load_cred(path):
    cred = {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if line and "=" in line and not line.startswith("#"):
                k, v = line.split("=", 1); cred[k.strip()] = v.strip()
    if "FEISHU_APP_ID" not in cred or "FEISHU_APP_SECRET" not in cred:
        sys.exit("[FAIL] .feishu-cred 缺 FEISHU_APP_ID / FEISHU_APP_SECRET")
    return cred

def http_post(url, body, headers=None, timeout=30):
    h = {"Content-Type": "application/json; charset=utf-8"}
    if headers: h.update(headers)
    r = urllib.request.Request(url, data=json.dumps(body).encode("utf-8"), headers=h, method="POST")
    try:
        with urllib.request.urlopen(r, timeout=timeout) as resp:
            return resp.status, json.loads(resp.read().decode("utf-8", "replace"))
    except urllib.error.HTTPError as e:
        try: return e.code, json.loads(e.read().decode("utf-8", "replace"))
        except Exception: return e.code, {}
    except Exception as e:
        return -1, {"err": str(e)}

def http_get(url, token, timeout=30):
    r = urllib.request.Request(url, headers={"Authorization": f"Bearer {token}"}, method="GET")
    try:
        with urllib.request.urlopen(r, timeout=timeout) as resp:
            return resp.status, json.loads(resp.read().decode("utf-8", "replace"))
    except urllib.error.HTTPError as e:
        try: return e.code, json.loads(e.read().decode("utf-8", "replace"))
        except Exception: return e.code, {}
    except Exception as e:
        return -1, {"err": str(e)}

def get_tenant_token(cred):
    st, d = http_post(f"{BASE}/open-apis/auth/v3/tenant_access_token/internal",
                      {"app_id": cred["FEISHU_APP_ID"], "app_secret": cred["FEISHU_APP_SECRET"]})
    tok = d.get("tenant_access_token")
    if not tok:
        sys.exit(f"[FAIL] tenant token: code={d.get('code')} msg={d.get('msg')}")
    return tok


# ── Bitable 结构抓取（分页）────────────────────────────────────────────────

def get_paged(token, path, key):
    out, page_token = [], None
    while True:
        q = "?page_size=100" + (f"&page_token={urllib.parse.quote(page_token)}" if page_token else "")
        st, d = http_get(f"{BASE}{path}{q}", token)
        if d.get("code") != 0:
            print(f"  [WARN] {path} code={d.get('code')} msg={str(d.get('msg'))[:60]}"); break
        data = d.get("data") or {}
        out.extend(data.get(key) or [])
        if data.get("has_more") and data.get("page_token"):
            page_token = data["page_token"]
        else:
            break
    return out

def fetch_schema(token, app_token, with_counts=True):
    """拉全部表 + 字段 + 链接 property + 记录计数（只元数据）。"""
    tables = get_paged(token, f"/open-apis/bitable/v1/apps/{app_token}/tables", "items")
    schema = {"app_token": app_token, "tables": []}
    for t in tables:
        tid, tname = t.get("table_id"), t.get("name")
        fields = get_paged(token, f"/open-apis/bitable/v1/apps/{app_token}/tables/{tid}/fields", "items")
        rec_total = None
        if with_counts:
            st, d = http_get(f"{BASE}/open-apis/bitable/v1/apps/{app_token}/tables/{tid}/records?page_size=1", token)
            rec_total = (d.get("data") or {}).get("total")
        schema["tables"].append({"table_id": tid, "name": tname, "record_count": rec_total,
                                 "fields": [{"field_id": f.get("field_id"), "field_name": f.get("field_name"),
                                             "type": f.get("type"), "property": f.get("property")} for f in fields]})
    return schema


# ── 映射：Bitable schema → CogMem SchemaSyncInput ──────────────────────────

def primary_field(fields):
    """推断主字段：autonumber(1005) 优先，否则首个非链接字段，否则首个字段。"""
    for f in fields:
        if f.get("type") == 1005: return f.get("field_name")
    for f in fields:
        if f.get("type") not in LINK_TYPES: return f.get("field_name")
    return fields[0].get("field_name") if fields else None

def enum_values(prop):
    if not prop: return []
    opts = prop.get("options") or prop.get("list") or []
    return [o.get("name") for o in opts if isinstance(o, dict) and o.get("name")]

def transform(schema, system_id):
    """Bitable schema → (objects, links)。name=table_id 稳定键，display_name=中文表名。"""
    tables = schema["tables"]
    # 目标表主字段索引（供 link.to_field）
    pk_by_tid = {t["table_id"]: primary_field(t["fields"]) for t in tables}
    name_by_tid = {t["table_id"]: t["name"] for t in tables}

    objects, links = [], []
    for t in tables:
        tid, tname, fields = t["table_id"], t["name"], t["fields"]
        objs_fields = []
        for f in fields:
            ftype = f.get("type")
            fe = {"name": f.get("field_name"), "type": FTYPE.get(ftype, f"type{ftype}")}
            if ftype in SELECT_TYPES:
                ev = enum_values(f.get("property"))
                if ev: fe["enum_values"] = ev
            objs_fields.append(fe)
        objects.append({
            "name": tid,
            "display_name": tname,
            "primary_key": primary_field(fields) or "",
            "aliases": [tname] if tname else [],
            "fields": objs_fields,
        })
        # 链接字段 → LinkSchema
        for f in fields:
            if f.get("type") not in LINK_TYPES: continue
            prop = f.get("property") or {}
            target_tid = prop.get("table_id")
            if not target_tid: continue
            multiple = bool(prop.get("multiple"))
            links.append({
                "from_object": tid,
                "from_field": f.get("field_name"),
                "to_object": target_tid,
                "to_field": pk_by_tid.get(target_tid) or name_by_tid.get(target_tid) or "",
                "relation": f.get("field_name") or "links_to",
                "cardinality": "many_to_many" if multiple else "many_to_one",
            })
    return {"system_id": system_id, "objects": objects, "links": links, "actions": []}


# ── CogMem 连接 ───────────────────────────────────────────────────────────

def cogmem_conn(args):
    """返回 (base_url, admin_token)。优先 --cogmem-home 读 runtime.json。"""
    if args.cogmem_home:
        rj = os.path.join(os.path.expanduser(args.cogmem_home), "runtime.json")
        with open(rj, encoding="utf-8") as f:
            d = json.load(f)
        return f"http://127.0.0.1:{d['port']}", d["auth_token"]
    if args.port and args.token:
        return f"http://127.0.0.1:{args.port}", args.token
    sys.exit("[FAIL] 需 --cogmem-home 或 (--port + --token)")

def sync_to_cogmem(base, token, sync_input, workspace_id):
    body = dict(sync_input)
    if workspace_id: body["workspace_id"] = workspace_id
    st, d = http_post(f"{base}/v1/ontology/sync", body, headers={"Authorization": f"Bearer {token}"})
    return st, d


# ── main ──────────────────────────────────────────────────────────────────

def main():
    ap = argparse.ArgumentParser(description="Bitable → CogMem 业务本体连接器")
    ap.add_argument("--app-token", default=DEFAULT_APP_TOKEN)
    ap.add_argument("--system-id", default=DEFAULT_SYSTEM_ID)
    ap.add_argument("--cred", default=os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), ".feishu-cred"))
    ap.add_argument("--cogmem-home", default=None, help="CogMem home（读 runtime.json）")
    ap.add_argument("--port", type=int, default=None)
    ap.add_argument("--token", default=None, help="CogMem admin token")
    ap.add_argument("--workspace-id", default=None)
    ap.add_argument("--dry-run", action="store_true", help="只构建+打印映射，不 POST")
    ap.add_argument("--schema-cache", default=None, help="用已存 schema JSON 离线构建（不打 Bitable API）")
    ap.add_argument("--save-schema", default=None, help="把现拉的 schema 存到该路径（规范缓存，供离线复用）")
    ap.add_argument("--no-counts", action="store_true", help="跳过记录计数（更快）")
    args = ap.parse_args()

    # 1. schema（缓存或现拉）
    if args.schema_cache:
        with open(args.schema_cache, encoding="utf-8") as f:
            schema = json.load(f)
        print(f"[schema] 从缓存加载 {args.schema_cache}: {len(schema['tables'])} 表")
    else:
        cred = load_cred(args.cred)
        tok = get_tenant_token(cred)
        print("[bitable] tenant token ok，抓取结构…")
        schema = fetch_schema(tok, args.app_token, with_counts=not args.no_counts)
        print(f"[bitable] {len(schema['tables'])} 表")
        if args.save_schema:
            json.dump(schema, open(args.save_schema, "w", encoding="utf-8"), ensure_ascii=False, indent=1)
            print(f"[schema] 已存 {args.save_schema}")

    # 2. 映射
    sync_input = transform(schema, args.system_id)
    n_obj, n_link = len(sync_input["objects"]), len(sync_input["links"])
    n_field = sum(len(o["fields"]) for o in sync_input["objects"])
    print(f"[map] objects={n_obj} fields={n_field} links={n_link}")

    if args.dry_run:
        print("[dry-run] 不 POST。映射样例：")
        for o in sync_input["objects"][:2]:
            print(f"  obj name={o['name']} display={o['display_name']} pk={o['primary_key']} fields={len(o['fields'])}")
        for l in sync_input["links"][:3]:
            print(f"  link {l['from_object']}.{l['from_field']} -> {l['to_object']}.{l['to_field']} ({l['cardinality']})")
        # 存映射供检查
        out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".tmp-bitable-sync-input.json")
        json.dump(sync_input, open(os.path.abspath(out), "w", encoding="utf-8"), ensure_ascii=False, indent=1)
        print(f"[dry-run] 映射已存 .tmp-bitable-sync-input.json")
        return

    # 3. POST 到 CogMem
    base, admin = cogmem_conn(args)
    print(f"[cogmem] {base} sync…")
    st, d = sync_to_cogmem(base, admin, sync_input, args.workspace_id)
    if st == 200:
        print(f"[sync OK] objects_created={d.get('objects_created')} objects_updated={d.get('objects_updated')} "
              f"links_upserted={d.get('links_upserted')} actions_upserted={d.get('actions_upserted')} "
              f"skills_reverified={d.get('skills_reverified')}")
        skipped = d.get("skipped") or []
        if skipped:
            print(f"[sync] skipped {len(skipped)}: {skipped[:5]}")
    else:
        print(f"[sync FAIL] http={st} {json.dumps(d, ensure_ascii=False)[:300]}")
        sys.exit(1)

if __name__ == "__main__":
    main()