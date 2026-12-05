// 編集画面で使う wasm（backend/crates/brikrs-core-wasm）をビルドして src/wasm/ に置く。
// `npm run wasm`。`npm run dev` の前にも自動で走る（Docker のビルドでは Dockerfile の wasm ステージが作る）。
//
// 要るもの：rustup target add wasm32-unknown-unknown、cargo install wasm-bindgen-cli --version <版> --locked
// wasm-bindgen-cli の版は、Cargo.lock の wasm-bindgen と完全に同じでなければならない（違うと作れない）。
// Dockerfile の WASM_BINDGEN_VERSION も同じ版に揃っているかをここで確かめる。

import { spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const frontend = fileURLToPath(new URL('..', import.meta.url))
const backend = fileURLToPath(new URL('../../backend', import.meta.url))
const root = fileURLToPath(new URL('../..', import.meta.url))

function fail(msg) {
  console.error(`\n[wasm] ${msg}\n`)
  process.exit(1)
}

function run(cmd, args, cwd) {
  const r = spawnSync(cmd, args, { cwd, stdio: 'inherit' })
  if (r.error) fail(`${cmd} を実行できません：${r.error.message}`)
  if (r.status !== 0) fail(`${cmd} ${args.join(' ')} が失敗しました`)
}

// 3か所の版を揃える：Cargo.lock の wasm-bindgen・Dockerfile の WASM_BINDGEN_VERSION・入っている wasm-bindgen-cli
const lock = readFileSync(`${backend}/Cargo.lock`, 'utf8')
const want = lock.match(/^name = "wasm-bindgen"\nversion = "([^"]+)"/m)?.[1]
if (!want) fail('backend/Cargo.lock に wasm-bindgen が見つかりません')
const docker = readFileSync(`${root}/Dockerfile`, 'utf8').match(/^ARG WASM_BINDGEN_VERSION=(\S+)/m)?.[1]
if (docker !== want) {
  fail(`Dockerfile の WASM_BINDGEN_VERSION（${docker}）を Cargo.lock の wasm-bindgen（${want}）に揃えてください`)
}
const installed = spawnSync('wasm-bindgen', ['--version'], { encoding: 'utf8' })
const have = installed.stdout?.trim().split(/\s+/)[1]
if (have !== want) {
  fail(
    `${have ? `wasm-bindgen-cli ${have} が入っていますが、` : 'wasm-bindgen-cli が見つかりません。'}` +
      `${want} が要ります：\n  cargo install wasm-bindgen-cli --version ${want} --locked`,
  )
}

run('cargo', ['build', '--profile', 'wasm', '--target', 'wasm32-unknown-unknown', '-p', 'brikrs-core-wasm'], backend)
run(
  'wasm-bindgen',
  [
    '--target',
    'web',
    '--out-dir',
    'src/wasm',
    `${backend}/target/wasm32-unknown-unknown/wasm/brikrs_core_wasm.wasm`,
  ],
  frontend,
)
console.log('[wasm] src/wasm/ を作りました')
