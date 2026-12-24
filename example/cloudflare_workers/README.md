# Cloudflare Workers example (実験的)

```bash
rustup target add wasm32-unknown-unknown
cargo install worker-build --version 0.9.0 --locked
worker-build --release
npm install --no-save miniflare@5
node verify/smoke.mjs "$PWD/build"   # workerd 上での動作確認
node verify/bench.mjs "$PWD/build"   # CPU 時間の計測 (Linux のみ)
```

- 受信 body の上限は `RUNBRIDGE_MAX_BODY_SIZE`(wrangler の `[vars]`、既定 5MB)で変えられる
- KV / D1 などの future は `!Send` なので `.into_send()` で包む
- `fixed_file` は実行時に `std::fs` を使うため Workers では使えない
- `std::time::Instant::now()` / `SystemTime::now()` は wasm32-unknown-unknown で panic する
