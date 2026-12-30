// One turn, as newline-delimited JSON on stdout — the shape a supervisor can stream.
//
//   echo '{"prompt":"hello"}' | node scripts/diverge-turn.mjs
//
// Where `run-turn.mjs` prints a verdict at the end for a person or CI, this prints each event as it
// happens for a program that is drawing a run: the Diverge container contract wants a run's stream,
// and a stream cannot be assembled from a summary. It says only what a caller can act on —
// `conversation` (so the next turn resumes this one), `text` (a delta), `usage`, `error`, `end` —
// and keeps everything else off stdout, because stdout is the channel.
//
// Environment: SPARKACEHARNESS_DATA (data dir), SPARKACEHARNESS_WORKSPACE (workspace),
// SPARKACEHARNESS_ENDPOINT / SPARKACEHARNESS_MODEL / SPARKACEHARNESS_CONTEXT / SPARKACEHARNESS_OUTPUT
// for the model, which is the template's `arguments` rather than anything read from disk.
import { resolveResources, SparkACEHarness } from '../packages/core/src/index.js'
import { fileURLToPath } from 'node:url'
import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const say = line => process.stdout.write(JSON.stringify(line) + '\n')
const note = line => process.stderr.write(line + '\n')

const positive = (raw, fallback) => {
  if (raw === undefined || raw === '') return fallback
  const value = Number.parseInt(raw, 10)
  if (!Number.isSafeInteger(value) || value <= 0) throw new Error(`not a positive integer: ${raw}`)
  return value
}

// One JSON line on stdin: {"prompt": "...", "conversationId": "..."} — the conversation is optional,
// and absent means a new one, whose id the first line reports.
let input = ''
for await (const chunk of process.stdin) input += chunk
const request = JSON.parse(input.trim() || '{}')
if (typeof request.prompt !== 'string' || !request.prompt.trim()) {
  note('stdin must carry {"prompt": "<text>", "conversationId": "<id, optional>"}')
  process.exit(2)
}

const dataDir = process.env.SPARKACEHARNESS_DATA || path.join(os.tmpdir(), 'sparkaceharness-diverge')
const workspace = process.env.SPARKACEHARNESS_WORKSPACE || dataDir
const endpoint = process.env.SPARKACEHARNESS_ENDPOINT
if (!endpoint) {
  note('SPARKACEHARNESS_ENDPOINT must name an OpenAI-compatible /v1 URL')
  process.exit(2)
}

const model = {
  source: 'custom',
  baseUrl: endpoint,
  modelId: process.env.SPARKACEHARNESS_MODEL || 'local-model',
  modelName: process.env.SPARKACEHARNESS_MODEL || 'local-model',
  contextWindow: positive(process.env.SPARKACEHARNESS_CONTEXT, 8192),
  outputTokenLimit: positive(process.env.SPARKACEHARNESS_OUTPUT, 1024),
}
const timeoutMilliseconds = positive(process.env.SPARKACEHARNESS_TIMEOUT, 600) * 1000

await fs.mkdir(dataDir, { recursive: true })
await fs.mkdir(workspace, { recursive: true })

const harness = new SparkACEHarness({ dataDir, resources: await resolveResources(path.join(root, 'resources')) })
let status = 'failed'
let failure = null
let finished = false

// A supervisor that stops a turn should stop it here, not leave a run open behind it.
const stop = signal => {
  failure = failure || `stopped (${signal})`
  void harness.close().catch(() => {})
}
process.once('SIGTERM', () => stop('SIGTERM'))
process.once('SIGINT', () => stop('SIGINT'))
const timer = setTimeout(() => stop(`no answer within ${timeoutMilliseconds / 1000}s`), timeoutMilliseconds)

try {
  await harness.initialize()
  await harness.updateSettings({ model, toolMode: process.env.SPARKACEHARNESS_TOOL_MODE || 'auto', workspace, disabledSkills: [] })
  const conversation = request.conversationId
    ? { id: request.conversationId }
    : await harness.createConversation({ workspace })
  say({ type: 'conversation', id: conversation.id })

  for await (const event of harness.send({ conversationId: conversation.id, text: request.prompt })) {
    if (event.type === 'part.delta' && typeof event.text === 'string') say({ type: 'text', text: event.text })
    else if (event.type === 'message.usage' && event.usage) say({ type: 'usage', usage: event.usage })
    else if (event.type === 'interaction.requested') {
      // Nobody is at a container's console: refuse, and say the run was blocked by a question rather
      // than reporting an answer it never got.
      await harness.respond(event.interaction.id, { approved: false, reason: 'diverge agent: no answerer' })
      failure = failure || `the run asked for input (${event.interaction.kind || 'interaction'}) and nobody was there`
    } else if (event.type === 'run.finished') {
      finished = true
      if (event.error) { failure = String(event.error); status = 'failed' } else status = 'answered'
    }
  }
  if (status === 'answered' && !finished) status = 'stopped'
} catch (error) {
  failure = `${error.message || error}`
} finally {
  clearTimeout(timer)
  await harness.close().catch(() => {})
}

say({ type: 'end', status, ...(failure ? { reason: failure } : {}) })
process.exit(status === 'answered' ? 0 : 1)
