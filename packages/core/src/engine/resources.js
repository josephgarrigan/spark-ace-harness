import fs from 'node:fs/promises'
import path from 'node:path'

/**
 * The read-only files SparkACEHarness runs with, under the repository's `resources/`.
 *   skills/                         structured edge skills (SKILL.md + operations.json + scripts)
 *   python/                         skill runtime (execute.py) and the hash-pinned requirements.lock
 *   local-model/catalog.json        downloadable models, pinned by revision and sha256
 *   local-model/runtime.json        the pinned llama.cpp commit and backends per platform
 *   local-model/runtime/<os>-<arch> llama-server built by scripts/build-local-model.mjs
 *   bin/<os>-<arch>/uv[.exe]        the pinned uv placed by scripts/fetch-uv.mjs (`pnpm runtime:fetch`)
 */
async function findOnPath(name) {
  for (const directory of (process.env.PATH || '').split(path.delimiter)) {
    if (!directory) continue
    const candidate = path.join(directory, name)
    if (await fs.stat(candidate).then(stat => stat.isFile(), () => false)) return candidate
  }
  return null
}

export async function resolveResources(root) {
  const target = `${process.platform}-${process.arch}`
  const resources = {
    root, skills: path.join(root, 'skills'), pythonRuntime: path.join(root, 'python'),
    catalog: JSON.parse(await fs.readFile(path.join(root, 'local-model', 'catalog.json'), 'utf8')),
    llamaPin: JSON.parse(await fs.readFile(path.join(root, 'local-model', 'runtime.json'), 'utf8')),
    uvPin: JSON.parse(await fs.readFile(path.join(root, 'uv.json'), 'utf8')),
    llamaDirectory: path.join(root, 'local-model', 'runtime', target),
  }
  resources.uv = path.join(root, 'bin', target, process.platform === 'win32' ? 'uv.exe' : 'uv')
  if (target.startsWith('android')) {
    // Android is not Linux for this key: node on Termux reports `android-arm64`, and uv publishes no
    // Android asset at all (its `aarch64-unknown-linux-gnu` build is glibc and will not link under
    // Bionic). The distribution carries uv — `pkg install uv` — so the binary is on PATH and there is
    // nothing here to fetch, pin or verify.
    const found = await findOnPath(process.platform === 'win32' ? 'uv.exe' : 'uv')
    if (!found) throw new Error(
      `缺少固定版本的 uv：${target} 的 uv 由系统包管理器提供，未在 PATH 中找到。请先运行 pkg install uv`)
    resources.uv = found
  } else {
    // `pnpm runtime:fetch` can only help a platform that is pinned. On any other it fails with a
    // message about the pin, which tells the operator to run a command that will fail the same way;
    // say what is actually wrong instead.
    if (!(resources.uvPin.targets || {})[target]) throw new Error(
      `缺少固定版本的 uv：${target} 未在 resources/uv.json 中配置。` +
      `已配置的平台：${Object.keys(resources.uvPin.targets || {}).join(', ') || '（无）'}。`)
    if (!await fs.stat(resources.uv).then(stat => stat.isFile(), () => false)) throw new Error(`缺少固定版本的 uv：${resources.uv}。请先运行 pnpm runtime:fetch`)
  }
  return resources
}
