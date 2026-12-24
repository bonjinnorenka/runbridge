// 使い方: node verify/smoke.mjs http://127.0.0.1:8080 [http://127.0.0.1:8787 ...]
// 起動済みの各サーバーで同じ操作を行い、最後に互いの書いたファイルを読めるか確認する
const bases = process.argv.slice(2);
if (!bases.length) throw new Error("base URL is required");
let failed = 0;
const check = (name, ok, detail = "") => {
  console.log(ok ? "ok  " : "FAIL", name, ok ? "" : detail);
  if (!ok) failed++;
};
const call = async (url, init) => {
  const res = await fetch(url, init);
  return [res.status, await res.text()];
};

for (const base of bases) {
  for (const raw of ["smoke-a.txt", "smoke 日本語 +&.txt"]) {
    const key = encodeURIComponent(raw);
    const value = `${base} ${raw} ${Date.now()}`;
    let r = await call(`${base}/objects/${key}`, { method: "PUT", body: value });
    check(`${base} PUT ${raw}`, r[0] === 200, r);
    r = await call(`${base}/objects/${key}`);
    check(`${base} GET ${raw}`, r[0] === 200 && r[1] === value, r);

    const [, putUrl] = await call(`${base}/presign/put/${key}`);
    r = await call(putUrl, { method: "PUT", body: `presigned ${value}` });
    check(`${base} presigned PUT ${raw}`, r[0] === 200, r);
    const [, getUrl] = await call(`${base}/presign/get/${key}`);
    r = await call(getUrl);
    check(`${base} presigned GET ${raw}`, r[0] === 200 && r[1] === `presigned ${value}`, r);
    r = await call(getUrl.replace("Expires=300", "Expires=900"));
    check(`${base} tampered URL is rejected`, r[0] === 403, r);
  }
  const r = await call(`${base}/objects/smoke-missing.txt`);
  check(`${base} missing object is 404`, r[0] === 404, r);
}

const seen = await Promise.all(bases.map((base) => call(`${base}/objects/smoke-a.txt`)));
check("every server reads the same object", seen.every((r) => r[0] === 200 && r[1] === seen[0][1]), seen);
process.exit(failed ? 1 : 0);
