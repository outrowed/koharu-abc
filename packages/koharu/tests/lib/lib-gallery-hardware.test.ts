import type { TFunction } from 'i18next'
import { beforeEach, describe, expect, it } from 'vitest'

import { useGallery } from '@/lib/gallery'
import {
  describeMemory,
  describeProblem,
  hasUsableGpu,
  listedGpus,
  needsAttention,
} from '@/lib/hardware'
import { normalizeUrls } from '@/lib/sentry/normalize'
import type { Device, Gpu, Memory, Reason, SeriesLink } from '@koharu/ipc/protocol'

const GALLERY_STORAGE_KEY = 'koharu.gallery'

const device: Device = {
  name: 'CUDA0',
  index: 1,
  description: 'Test GPU',
  backend: { kind: 'cuda', compute_capability: 120 },
  integrated: false,
}

const memory: Memory = { free: 2 * 2 ** 30, total: 8 * 2 ** 30 }

function gpu(status: Gpu['status'], description = 'Test GPU'): Gpu {
  return { device: { ...device, description }, status }
}

function series(url: string, title = url): SeriesLink {
  return { title, url, cover: null }
}

function translator(): { t: TFunction; calls: [string, unknown][] } {
  const calls: [string, unknown][] = []
  const t = ((key: string, options: unknown) => {
    calls.push([key, options])
    return key
  }) as unknown as TFunction
  return { t, calls }
}

describe('gallery persistence', () => {
  beforeEach(() => {
    localStorage.removeItem(GALLERY_STORAGE_KEY)
    useGallery.setState({ shelf: [], readings: {} })
  })

  it('keeps a series at the front of the shelf, moving an existing one instead of duplicating it', () => {
    const { keep } = useGallery.getState()
    keep(series('https://example.com/a', 'A'))
    keep(series('https://example.com/b', 'B'))
    keep(series('https://example.com/a', 'A'))

    expect(useGallery.getState().shelf).toEqual([
      series('https://example.com/a', 'A'),
      series('https://example.com/b', 'B'),
    ])
  })

  it('forgets a series by its url and leaves the rest of the shelf alone', () => {
    const { keep, forget } = useGallery.getState()
    keep(series('https://example.com/a'))
    keep(series('https://example.com/b'))

    forget('https://example.com/a')

    expect(useGallery.getState().shelf).toEqual([series('https://example.com/b')])
    forget('https://example.com/missing')
    expect(useGallery.getState().shelf).toEqual([series('https://example.com/b')])
  })

  it('remembers how a chapter reads without keeping the project name inside the reading', () => {
    useGallery.getState().remember({
      project: 'Book',
      direction: 'rtl',
      firstPage: 'left',
    })

    expect(useGallery.getState().readings).toEqual({
      Book: { direction: 'rtl', firstPage: 'left' },
    })
  })

  it('persists only the shelf and readings under its storage key', () => {
    useGallery.getState().keep(series('https://example.com/a', 'A'))
    useGallery.getState().remember({ project: 'Book', direction: 'ltr', firstPage: null })

    const stored = JSON.parse(localStorage.getItem(GALLERY_STORAGE_KEY) ?? 'null')
    expect(stored).toEqual({
      state: {
        shelf: [series('https://example.com/a', 'A')],
        readings: { Book: { direction: 'ltr', firstPage: null } },
      },
      version: 0,
    })
  })
})

describe('hardware helpers', () => {
  it('lists every GPU except the ones the runtime could use but passed over', () => {
    const running = gpu({ kind: 'running', memory }, 'Running')
    const usable = gpu({ kind: 'usable' }, 'Usable')
    const failed = gpu({ kind: 'failed', error: 'boom' }, 'Failed')
    const unusable = gpu(
      { kind: 'unusable', reason: { kind: 'driver', version: 12020, required: 13010 } },
      'Unusable',
    )

    expect(listedGpus([running, usable, failed, unusable])).toEqual([running, failed, unusable])
  })

  it('reports a usable GPU only when the runtime started on one or failed to start on it', () => {
    expect(hasUsableGpu([])).toBe(false)
    expect(hasUsableGpu([gpu({ kind: 'usable' }), gpu({ kind: 'unusable', reason: { kind: 'architecture', compute_capability: 61, required: 75 } })])).toBe(false)
    expect(hasUsableGpu([gpu({ kind: 'running', memory })])).toBe(true)
    expect(hasUsableGpu([gpu({ kind: 'failed', error: 'boom' })])).toBe(true)
  })

  it('warns without a running GPU or when one of the GPUs is unusable', () => {
    const running = gpu({ kind: 'running', memory })
    const usable = gpu({ kind: 'usable' })
    const unusable = gpu({
      kind: 'unusable',
      reason: { kind: 'driver', version: 12020, required: 13010 },
    })

    expect(needsAttention([])).toBe(true)
    expect(needsAttention([usable])).toBe(true)
    expect(needsAttention([running, usable])).toBe(false)
    expect(needsAttention([running, unusable])).toBe(true)
    expect(needsAttention([running, gpu({ kind: 'failed', error: 'boom' })])).toBe(false)
  })

  it('describes a failed start with its error', () => {
    const { t, calls } = translator()
    expect(describeProblem({ kind: 'failed', error: 'no driver' }, t)).toBe(
      'settings.hardware.failed',
    )
    expect(calls).toEqual([['settings.hardware.failed', { error: 'no driver' }]])
  })

  it('formats a driver version and required CUDA version for the message', () => {
    const { t, calls } = translator()
    const reason: Reason = { kind: 'driver', version: 13010, required: 12020 }
    expect(describeProblem({ kind: 'unusable', reason }, t)).toBe('settings.hardware.driver')
    expect(calls).toEqual([
      ['settings.hardware.driver', { version: '13.1', required: '12.2' }],
    ])
  })

  it('formats compute capabilities for the architecture message', () => {
    const { t, calls } = translator()
    const reason: Reason = { kind: 'architecture', compute_capability: 61, required: 75 }
    expect(describeProblem({ kind: 'unusable', reason }, t)).toBe('settings.hardware.architecture')
    expect(calls).toEqual([
      ['settings.hardware.architecture', { version: '6.1', required: '7.5' }],
    ])
  })

  it('reports free and total memory in gigabytes with at most one decimal', () => {
    const { t, calls } = translator()
    expect(describeMemory(memory, t)).toBe('settings.hardware.memoryFree')
    expect(calls).toHaveLength(1)
    const [key, options] = calls[0]!
    expect(key).toBe('settings.hardware.memoryFree')
    const formatted = options as { free: string; total: string }
    expect(formatted.free.match(/2(?:\.0)?/)).not.toBeNull()
    expect(formatted.total.match(/8(?:\.0)?/)).not.toBeNull()
    expect(formatted.free).toContain('GB')
    expect(formatted.total).toContain('GB')
  })
})

describe('sentry url normalization', () => {
  it('replaces the webview origin in frames, transactions, requests, spans, images and urls', () => {
    const event = normalizeUrls(
      {
        transaction: 'tauri://localhost/editor?page=1',
        request: { url: 'tauri://localhost/api/pages#top' },
        exception: {
          values: [
            {
              stacktrace: {
                frames: [
                  {
                    filename: 'tauri://localhost/_next/static/chunk.js',
                    abs_path: 'tauri://localhost/_next/static/chunk.js',
                  },
                ],
              },
            },
          ],
        },
        debug_meta: {
          images: [
            { type: 'sourcemap', code_file: 'tauri://localhost/_next/static/chunk.js.map' },
            { type: 'macho', code_file: 'tauri://localhost/app' },
          ],
        },
        spans: [
          {
            description: 'tauri://localhost/page',
            data: {
              url: 'tauri://localhost/page',
              'url.full': 'tauri://localhost/page',
              'http.url': 'tauri://localhost/page',
              other: 'tauri://localhost/untouched',
            },
          },
          { description: 'other' },
        ],
        urls: ['tauri://localhost/a', 'https://example.com/b', 42],
      } as never,
      'tauri://localhost',
    ) as unknown as {
      transaction: string
      request: { url: string }
      exception: { values: { stacktrace: { frames: { filename: string; abs_path: string }[] } }[] }
      debug_meta: { images: { code_file: string }[] }
      spans: { description: string; data: Record<string, unknown> }[]
      urls: unknown[]
    }

    expect(event.transaction).toBe('app:///editor?page=1')
    expect(event.request.url).toBe('app:///api/pages#top')
    expect(event.exception.values[0]!.stacktrace.frames[0]).toEqual({
      filename: 'app:///_next/static/chunk.js',
      abs_path: 'app:///_next/static/chunk.js',
    })
    expect(event.debug_meta.images.map((image) => image.code_file)).toEqual([
      'app:///_next/static/chunk.js.map',
      'tauri://localhost/app',
    ])
    expect(event.spans[0]!.description).toBe('app:///page')
    expect(event.spans[0]!.data).toEqual({
      url: 'app:///page',
      'url.full': 'app:///page',
      'http.url': 'app:///page',
      other: 'tauri://localhost/untouched',
    })
    expect(event.spans[1]!.description).toBe('other')
    expect(event.urls).toEqual(['app:///a', 'https://example.com/b', 42])
  })

  it('only matches the origin at a path, query, hash or boundary, not a longer host name', () => {
    const normalized = normalizeUrls(
      {
        transaction: 'tauri://localhost.evil/editor',
        request: { url: 'tauri://localhost?x=1' },
      } as never,
      'tauri://localhost',
    ) as unknown as { transaction: string; request: { url: string } }

    expect(normalized.transaction).toBe('tauri://localhost.evil/editor')
    expect(normalized.request.url).toBe('app:///?x=1')
  })
})
