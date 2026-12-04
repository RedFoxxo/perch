// Records what the TypeScript perch answers, for the Rust port to replay.
// Run with PERCH_RECORD=1: writes tests/golden/{tools,transcripts}.json from tests/golden/scenarios.json.
import { createHash } from 'node:crypto'
import { mkdtemp, readFile, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { Client } from '@modelcontextprotocol/sdk/client/index.js'
import { InMemoryTransport } from '@modelcontextprotocol/sdk/inMemory.js'
import { describe, it } from 'vitest'
import { parseResult, type Backend } from '../src/backend.js'
import { decodePng, encodeRgb } from '../src/png.js'
import { createServer } from '../src/server.js'
import { newSession } from '../src/tools/types.js'
import { windowsBackend, type OpRequest, type OpResponse } from '../src/windows.js'

const GOLDEN = join(import.meta.dirname, 'golden')

type Json = Record<string, unknown>
interface Runtime {
  bounds: { x: number; y: number; width: number; height: number }
  screen: [number, number]
  /** `get_window_state` says the window's app has the keyboard focus. */
  focus: boolean
  /** Actions answer with the keyboard focus, as WinForms does for UI Automation clicks. */
  actionTakesFocus: boolean
  /** The window answers without a picture. */
  noScreenshot: boolean
  windows: unknown[]
  errors: Record<string, string | null>
  throws: Record<string, string>
}
interface Step {
  call?: string
  args?: Json
  answers?: Json
  runtime?: Partial<Runtime>
}
interface Scenario {
  name: string
  backend?: 'windows'
  answers?: Json
  runtime?: Partial<Runtime>
  /** Files in the scenario's temp folder (`$DIR`): a fixture's name, or `text:` and the content. */
  files?: Record<string, string>
  steps: Step[]
}

/** Every string of `value` with `from` replaced by `to`. */
function swap<T>(value: T, from: string, to: string): T {
  if (typeof value === 'string') return value.split(from).join(to) as T
  if (Array.isArray(value)) return value.map((v) => swap(v, from, to)) as T
  if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, swap(v, from, to)])) as T
  return value
}

/** `{ "$fixture": name }` anywhere stands for that golden file's JSON. */
async function withFixtures(value: unknown): Promise<unknown> {
  if (Array.isArray(value)) return Promise.all(value.map(withFixtures))
  if (value && typeof value === 'object') {
    const fixture = (value as Json).$fixture
    if (typeof fixture === 'string') return JSON.parse(await readFile(join(GOLDEN, fixture), 'utf8'))
    return Object.fromEntries(await Promise.all(Object.entries(value).map(async ([k, v]) => [k, await withFixtures(v)] as const)))
  }
  return value
}

/** The picture every fake capture shows; the Rust replay draws the same one (src/replay.rs). */
function gradient(width: number, height: number): Buffer {
  const rgb = new Uint8Array(width * height * 3)
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) rgb.set([(x * 7) & 0xff, (y * 11) & 0xff, (x * y * 3) & 0xff], (y * width + x) * 3)
  }
  return encodeRgb(rgb, width, height)
}

/**
 * computer-use-linux, faked per tool: `{ "$throw": message }` fails the call, `{ "$text", "$error", "$images" }`
 * is a raw MCP answer, anything else is the JSON of its text block. The Rust replay keeps the same rules.
 */
function linuxBackend(answers: Json, calls: unknown[]): Backend {
  return {
    async call(tool, args) {
      calls.push({ tool, args })
      const answer = answers[tool] as Json | undefined
      if (answer === undefined || answer === null) throw new Error(`unexpected call to ${tool}`)
      if (typeof answer.$throw === 'string') throw new Error(answer.$throw)
      const images = ((answer.$images as { data: string; mimeType: string }[] | undefined) ?? []).map((i) => ({ type: 'image', ...i }))
      if ('$text' in answer) return parseResult({ content: [...images, { type: 'text', text: String(answer.$text) }], isError: Boolean(answer.$error) })
      const { $images: _, ...data } = answer
      return parseResult({ content: [...images, { type: 'text', text: JSON.stringify(data) }] })
    },
  }
}

/** open-computer-use's `op` command, faked over classic Notepad's records; the Rust replay keeps the same rules. */
function windowsRuntime(runtime: Runtime, notepad: { records: unknown[]; lines: string[] }, ops: unknown[]) {
  return {
    async op(r: OpRequest): Promise<OpResponse> {
      ops.push(r)
      const thrown = runtime.throws[r.tool]
      if (thrown) throw new Error(thrown)
      if (r.tool in runtime.errors) return { ok: false, ...(runtime.errors[r.tool] === null ? {} : { error: runtime.errors[r.tool]! }) }
      if (r.tool === 'list_windows') return { ok: true, windows: runtime.windows } as OpResponse
      if (r.tool === 'get_window_state') {
        const one = r.max_tree_nodes === 1
        return {
          ok: true,
          snapshot: {
            windowBounds: runtime.bounds,
            elements: one ? notepad.records.slice(0, 1) : notepad.records,
            treeLines: one ? notepad.lines.slice(0, 1) : notepad.lines,
            ...(runtime.focus ? { focusedSummary: 'edit Text Editor' } : {}),
            ...(r.include_screenshot && !runtime.noScreenshot ? { screenshotPngBase64: gradient(runtime.bounds.width, runtime.bounds.height).toString('base64') } : {}),
          },
        } as OpResponse
      }
      return { ok: true, snapshot: runtime.actionTakesFocus ? { focusedSummary: 'button Save' } : {} }
    },
    async captureScreen() {
      ops.push({ tool: 'screenshot' })
      if (runtime.throws.screenshot) throw new Error(runtime.throws.screenshot)
      return gradient(...runtime.screen)
    },
  }
}

/** A picture as its size and the digest of its pixels: Node and Rust compress the same pixels differently. */
function digest(content: unknown): unknown {
  return (content as Json[]).map((c) => {
    if (c.type !== 'image') return c
    const { width, height, rgb } = decodePng(Buffer.from(String(c.data), 'base64'))
    return { type: 'image', mimeType: c.mimeType, size: [width, height], sha256: createHash('sha256').update(rgb).digest('hex') }
  })
}

async function run(scenario: Scenario) {
  const dir = await mkdtemp(join(tmpdir(), 'perch-rec-'))
  for (const [name, content] of Object.entries(scenario.files ?? {})) {
    await writeFile(join(dir, name), content.startsWith('text:') ? content.slice(5) : await readFile(join(GOLDEN, content)))
  }
  const windows = scenario.backend === 'windows'
  const calls: unknown[] = []
  const answers: Json = { list_windows: { windows: [{ window_id: 7, app_id: 'app', pid: 1 }] } }
  const runtime: Runtime = {
    bounds: { x: 100, y: 50, width: 800, height: 600 },
    screen: [640, 360],
    focus: false,
    actionTakesFocus: false,
    noScreenshot: false,
    windows: [{ app: 'Notepad', id: 4242, title: 'Untitled - Notepad' }],
    errors: {},
    throws: {},
  }
  const prepare = async (changes: unknown) => swap(await withFixtures(changes), '$DIR', dir) as Json
  Object.assign(answers, await prepare(scenario.answers ?? {}))
  Object.assign(runtime, scenario.runtime ?? {})
  const notepad = JSON.parse(await readFile(join(GOLDEN, 'notepad.json'), 'utf8')) as { records: unknown[]; lines: string[] }
  const backend = windows ? windowsBackend(windowsRuntime(runtime, notepad, calls)) : linuxBackend(answers, calls)

  const [serverSide, clientSide] = InMemoryTransport.createLinkedPair()
  const client = new Client({ name: 'record', version: '0' })
  await Promise.all([createServer({ backend, session: newSession() }).connect(serverSide), client.connect(clientSide)])

  const steps: unknown[] = []
  for (const step of scenario.steps) {
    if (step.answers) Object.assign(answers, await prepare(step.answers))
    if (step.runtime) Object.assign(runtime, step.runtime)
    if (!step.call) {
      steps.push(step)
      continue
    }
    calls.length = 0
    const result = await client.callTool({ name: step.call, arguments: swap(step.args ?? {}, '$DIR', dir) })
    const recorded = {
      call: step.call,
      args: step.args ?? {},
      result: { content: windows ? digest(result.content) : result.content, ...(result.isError ? { isError: true } : {}) },
      backend: structuredClone(calls),
    }
    steps.push(swap(recorded, dir, '$DIR'))
  }
  await client.close()
  return { ...scenario, steps }
}

describe.runIf(process.env.PERCH_RECORD === '1')('record', () => {
  it('writes the goldens', async () => {
    const scenarios = JSON.parse(await readFile(join(GOLDEN, 'scenarios.json'), 'utf8')) as Scenario[]
    const recorded = []
    for (const s of scenarios) recorded.push(await run(s))
    await writeFile(join(GOLDEN, 'transcripts.json'), `${JSON.stringify(recorded, null, 2)}\n`)

    const [serverSide, clientSide] = InMemoryTransport.createLinkedPair()
    const client = new Client({ name: 'record', version: '0' })
    await Promise.all([createServer({ backend: linuxBackend({}, []), session: newSession() }).connect(serverSide), client.connect(clientSide)])
    await writeFile(join(GOLDEN, 'tools.json'), `${JSON.stringify((await client.listTools()).tools, null, 2)}\n`)
    await client.close()
  }, 60_000)
})
