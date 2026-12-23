import { QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render as testingRender, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'

import { PipelinePreferences } from '@/components/preferences/PipelinePreferences'
import { queryClient } from '@/lib/queries'
import { commands, type Model, type PipelineConfig } from '@koharu/ipc/protocol'

// The remote section asks the host whether a server token is stored; never
// reach the Tauri bridge from a test (mirrors editor-components.test.tsx).
const hasServerToken = vi.hoisted(() => vi.fn(async () => false))
const setServerToken = vi.hoisted(() => vi.fn(async () => null))
vi.mock('@koharu/ipc/protocol', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@koharu/ipc/protocol')>()
  return {
    ...actual,
    commands: { ...actual.commands, hasServerToken, setServerToken },
  }
})

function render(ui: React.ReactNode) {
  return testingRender(<QueryClientProvider client={queryClient}>{ui}</QueryClientProvider>)
}

const models: Model[] = [
  { reference: 'acme/translator', name: 'Translator', vendor: 'acme', images: true, tools: false },
]

const base: PipelineConfig = {
  detector: { model: 'koharu-layout-highres', onomatopoeia: true, style: false },
  recognizer: { model: 'hayai-ocr' },
  inpainter: { model: 'lama', prompt: 'keep the art' },
  translator: { model: 'acme/translator', target: 'en', vision: true },
  remote: null,
}

describe('pipeline preferences', () => {
  it('renders every stage section, its model select, and the whole-run remote field', async () => {
    const user = userEvent.setup()
    render(<PipelinePreferences value={base} models={models} onChange={vi.fn()} />)

    expect(screen.getByRole('heading', { name: 'Pipeline' })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Detector' })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Recognizer' })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Inpainter' })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Translator' })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Processing server' })).toBeInTheDocument()

    // Deterministic accessible names (en locale): per-stage model selects.
    expect(screen.getByLabelText('Detector model')).toBeInTheDocument()
    expect(screen.getByLabelText('Recognizer model')).toBeInTheDocument()
    expect(screen.getByLabelText('Inpainter model')).toBeInTheDocument()
    expect(screen.getByLabelText('Translator model')).toBeInTheDocument()
    expect(screen.getByLabelText('Server address')).toBeInTheDocument()
    expect(screen.getByLabelText('Server token')).toBeInTheDocument()

    // Options already set are shown as set.
    expect(screen.getByRole('switch', { name: 'Onomatopoeia' })).toBeChecked()
    expect(screen.getByRole('switch', { name: 'Style detection' })).not.toBeChecked()
    expect(screen.getByRole('switch', { name: 'Vision' })).toBeChecked()
    expect(screen.getByLabelText('Prompt')).toHaveValue('keep the art')

    // The remote address starts empty (local run) and the token is not configured.
    expect(screen.getByLabelText('Server address')).toHaveValue('')
    expect(screen.getByLabelText('Server token')).toHaveAttribute('placeholder', 'Not configured')

    await user.tab()
    expect(hasServerToken).toHaveBeenCalled()
  })

  it('commits the remote url on blur and preserves unrelated fields', async () => {
    const onChange = vi.fn()
    render(<PipelinePreferences value={base} models={models} onChange={onChange} />)

    const url = screen.getByLabelText('Server address')
    fireEvent.change(url, { target: { value: '  http://192.168.0.10:47823  ' } })
    // Typing only drafts locally; the commit happens on blur.
    expect(onChange).not.toHaveBeenCalled()
    fireEvent.blur(url)

    expect(onChange).toHaveBeenCalledTimes(1)
    const next = onChange.mock.calls[0][0] as PipelineConfig
    expect(next.remote).toEqual({ url: 'http://192.168.0.10:47823' })
    expect(next.detector).toEqual(base.detector)
    expect(next.recognizer).toEqual(base.recognizer)
    expect(next.inpainter).toEqual(base.inpainter)
    expect(next.translator).toEqual(base.translator)
  })

  it('clears remote back to a local run when the address is emptied', async () => {
    const onChange = vi.fn()
    const value: PipelineConfig = { ...base, remote: { url: 'http://192.168.0.10:47823' } }
    render(<PipelinePreferences value={value} models={models} onChange={onChange} />)

    const url = screen.getByLabelText('Server address')
    expect(url).toHaveValue('http://192.168.0.10:47823')
    fireEvent.change(url, { target: { value: '' } })
    fireEvent.blur(url)

    expect(onChange).toHaveBeenCalledTimes(1)
    const next = onChange.mock.calls[0][0] as PipelineConfig
    expect(next.remote).toBeNull()
    expect(next.detector).toEqual(base.detector)
    expect(next.translator).toEqual(base.translator)
  })

  it('changing a stage switch preserves the other stages and the remote url', async () => {
    const user = userEvent.setup()
    const onChange = vi.fn()
    const value: PipelineConfig = { ...base, remote: { url: 'http://192.168.0.10:47823' } }
    render(<PipelinePreferences value={value} models={models} onChange={onChange} />)

    await user.click(screen.getByRole('switch', { name: 'Style detection' }))

    expect(onChange).toHaveBeenCalledTimes(1)
    const next = onChange.mock.calls[0][0] as PipelineConfig
    expect(next.detector).toEqual({ ...base.detector, style: true })
    expect(next.recognizer).toEqual(base.recognizer)
    expect(next.inpainter).toEqual(base.inpainter)
    expect(next.translator).toEqual(base.translator)
    expect(next.remote).toEqual({ url: 'http://192.168.0.10:47823' })
  })

  it('stores the server token on blur through the host command', async () => {
    const user = userEvent.setup()
    render(<PipelinePreferences value={base} models={models} onChange={vi.fn()} />)

    const token = screen.getByLabelText('Server token')
    await user.type(token, 's3cret')
    fireEvent.blur(token)

    await waitFor(() => expect(setServerToken).toHaveBeenCalledWith('s3cret'))
  })

  it('shows no clear-token button while no token is stored', async () => {
    render(<PipelinePreferences value={base} models={models} onChange={vi.fn()} />)
    await waitFor(() => expect(hasServerToken).toHaveBeenCalled())
    expect(screen.queryByRole('button', { name: 'Clear the server token' })).not.toBeInTheDocument()
  })
})

const initial: PipelineConfig = {
  detector: { model: 'koharu-layout-highres', onomatopoeia: true, style: false },
  recognizer: { model: 'manga-ocr-ar' },
  inpainter: { model: 'lama', fill: 'flux3-klein', prompt: 'Clean it' },
  translator: {},
}

function Harness({ onChange }: { onChange: (value: PipelineConfig) => void }) {
  const [value, setValue] = useState(initial)
  return (
    <PipelinePreferences
      models={[]}
      value={value}
      onChange={(next) => {
        setValue(next)
        onChange(next)
      }}
    />
  )
}

function renderHarness(onChange: (value: PipelineConfig) => void) {
  return render(
    <QueryClientProvider client={queryClient}>
      <Harness onChange={onChange} />
    </QueryClientProvider>,
  )
}

describe('PipelinePreferences per-stage execution', () => {
  it('shows no endpoint fields while every stage is local', () => {
    renderHarness(vi.fn())

    expect(screen.queryByLabelText('Base URL')).not.toBeInTheDocument()
    for (const toggle of screen.getAllByRole('switch', { name: 'Run remotely' })) {
      expect(toggle).not.toBeChecked()
    }
    expect(screen.getAllByRole('switch', { name: 'Run remotely' })).toHaveLength(3)
  })

  it('writes a remote endpoint for one stage and preserves the rest', () => {
    const onChange = vi.fn()
    renderHarness(onChange)

    fireEvent.click(screen.getAllByRole('switch', { name: 'Run remotely' })[0])
    expect(onChange).toHaveBeenLastCalledWith({
      ...initial,
      detector: { ...initial.detector, remote: { base_url: null, model: null } },
    })

    fireEvent.change(screen.getByLabelText('Base URL'), {
      target: { value: 'http://localhost:8000' },
    })
    fireEvent.change(screen.getByLabelText('Model override (optional)'), {
      target: { value: 'custom-detector' },
    })
    expect(onChange).toHaveBeenLastCalledWith({
      ...initial,
      detector: {
        ...initial.detector,
        remote: { base_url: 'http://localhost:8000', model: 'custom-detector' },
      },
    })

    fireEvent.click(screen.getByRole('switch', { name: 'Run remotely', checked: true }))
    expect(onChange).toHaveBeenLastCalledWith({
      ...initial,
      detector: { ...initial.detector, remote: null },
    })
    expect(screen.queryByLabelText('Base URL')).not.toBeInTheDocument()
  })
})
