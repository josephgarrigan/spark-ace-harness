// Runs one turn and prints what happened, with no browser: the same engine the web UI drives, so CI,
// a script and a phone can ask the harness a question.
//
//   node scripts/run-turn.mjs --workspace /abs/dir --prompt "…"
//     [--endpoint http://127.0.0.1:8080/v1] [--model <id>] [--context 8192] [--output 1024]
//     [--data <dir>] [--tool-mode auto|confirm|full] [--timeout 300] [--json]
//
// Exit codes are the verdict, not the prose: 0 answered, 1 failed or stopped without an answer,
// 2 usage. `--json` writes one object — {status, text, events, milliseconds, usage} — so a caller
// never has to parse a transcript to find out what happened.
//
// `--endpoint` builds a `custom` model rather than using a catalogued local one, because the point of
// a headless run is usually a server somebody else already started (llama-server, LiteLLM, a phone).
import { resolveResources, SparkACEHarness } from '../packages/core/src/index.js'
import { fileURLToPath } from 'node:url'
import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')

function option(name, fallback = null) {
  const index = process.argv.indexOf(`--${name}`)
  return index > 0 && process.argv[index + 1] ? process.argv[index + 1] : fallback
}

const prompt = option('prompt')
const workspace = option('workspace')
const json = process.argv.includes('--json')
if (!prompt || !workspace || !path.isAbsolute(workspace)) {
  console.error('usage: run-turn.mjs --workspace <absolute dir> --prompt "<text>" [--endpoint URL] [--json]')
  process.exit(2)
}

const number = (name, fallback) => {
  const raw = option(name)
  if (raw === null) return fallback
  const value = Number.parseInt(raw, 10)
  if (!Number.isSafeInteger(value) || value <= 0) throw new Error(`--${name} must be a positive integer`)
  return value
}

const contextWindow = number('context', 8192)
const outputTokenLimit = number('output', 1024)
if (outputTokenLimit >= contextWindow) throw new Error('--output must be smaller than --context')

const endpoint = option('endpoint')
const model = endpoint
  ? {
      source: 'custom', baseUrl: endpoint, modelId: option('model', 'local-model'), modelName: option('model', 'local-model'),
      contextWindow, outputTokenLimit,
    }
  : { source: 'local', id: option('model') || undefined }

const dataDir = option('data', path.join(os.tmpdir(), 'sparkaceharness-run-turn'))
const toolMode = option('tool-mode', 'auto')
const timeoutMilliseconds = number('timeout', 300) * 1000

await fs.mkdir(dataDir, { recursive: true })
await fs.mkdir(workspace, { recursive: true })

const harness = new SparkACEHarness({ dataDir, resources: await resolveResources(path.join(root, 'resources')) })
const started = Date.now()
let text = ''
let usage = null
const events = []
let status = 'failed'
let failure = null

// A turn that asks a question and gets no answer hangs forever in a terminal; refuse every
// interaction and say so, because an unattended run has nobody to ask.
const timer = setTimeout(async () => {
  failure = `no answer within ${timeoutMilliseconds / 1000}s`
  await harness.close().catch(() => {})
}, timeoutMilliseconds)

try {
  await harness.initialize()
  await harness.updateSettings({ model, toolMode, workspace, disabledSkills: [] })
  const conversation = await harness.createConversation({ workspace })
  const conversationId = conversation.id

  for await (const event of harness.send({ conversationId, text: prompt })) {
    events.push(event)
    if (event.type === 'part.delta' && typeof event.text === 'string') text += event.text
    if (event.type === 'message.usage' && event.usage) usage = event.usage
    if (event.type === 'interaction.requested') {
      // Say no, and record that the run was blocked by a question rather than answering it silently.
      await harness.respond(event.interaction.id, { approved: false, reason: 'headless run: no answerer' })
      failure = failure || `the run asked for input (${event.interaction.kind || 'interaction'}) and nobody was there`
    }
    if (event.type === 'run.finished') {
      // The engine's verdict is the presence of `error`, not a status word: a run that threw says so
      // here, and dropping that field is how a runner reports "failed" with no reason at all.
      if (event.error) { failure = String(event.error); status = 'failed' } else status = 'answered'
      if (!json && typeof event.text === 'string' && event.text.trim()) text = event.text
    }
  }
  if (status === 'answered' && !text.trim()) status = 'empty'
} catch (error) {
  failure = `${error.message || error}`
} finally {
  clearTimeout(timer)
  await harness.close().catch(() => {})
}

const result = {
  status: failure && status !== 'answered' ? 'failed' : status,
  text: text.trim(), events: events.map(event => event.type),
  milliseconds: Date.now() - started, usage,
  ...(failure ? { reason: failure } : {}),
}
if (json) console.log(JSON.stringify(result))
else {
  console.log(result.text || `(no answer) — ${result.status}${result.reason ? ': ' + result.reason : ''}`)
  console.log(`--- ${result.status} in ${result.milliseconds} ms, ${events.length} events ---`)
}
process.exit(result.status === 'answered' ? 0 : 1)
