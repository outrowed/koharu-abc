import { QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render as testingRender, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'

import { PipelinePreferences } from '@/components/preferences/PipelinePreferences'
import { queryClient } from '@/lib/queries'
import { commands, type Model, type PipelineConfig } from '@koharu/ipc/protocol'

const models: Model[] = [
  { reference: 'acme/translator', name: 'Translator', vendor: 'acme', images: true, tools: false },
  {
    reference: 'acme/other',
    name: 'Other Translator',
    vendor: 'acme',
    images: false,
    tools: false,
  },
]

const base: PipelineConfig = {
  detector: { model: 'koharu-layout-highres', onomatopoeia: true, style: false },
  recognizer: { model: 'hayai-ocr' },
  inpainter: { model: 'lama', prompt: 'keep the art' },
  translator: { model: 'acme/translator', target: 'en', vision: true },
  remote: null,
}

async function renderPipeline(
  onChange = vi.fn(),
  value: PipelineConfig = base,
  serverToken = false,
) {
  vi.spyOn(commands, 'hasServerToken').mockResolvedValue(serverToken)
  vi.spyOn(commands, 'setServerToken').mockResolvedValue(null)
  const user = userEvent.setup()
  testingRender(
    <QueryClientProvider client={queryClient}>
      <PipelinePreferences value={value} models={models} onChange={onChange} />
    </QueryClientProvider>,
  )
  await waitFor(() =>
    expect(screen.getByLabelText('Server token')).toHaveAttribute(
      'placeholder',
      serverToken ? 'Configured' : 'Not configured',
    ),
  )
  return { user, onChange }
}

/** Gives the model picker's virtualized list a measurable viewport in jsdom. */
function withVirtualListMetrics() {
  const height = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
  const width = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientWidth')
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: 288 })
  Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, value: 256 })
  return () => {
    if (height) Object.defineProperty(HTMLElement.prototype, 'clientHeight', height)
    else delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientHeight
    if (width) Object.defineProperty(HTMLElement.prototype, 'clientWidth', width)
    else delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientWidth
  }
}

describe('pipeline preferences extra', () => {
  it('changes the recognizer and inpainter model selects and leaves the detector fixed', async () => {
    const { user, onChange } = await renderPipeline()

    await user.click(screen.getByRole('combobox', { name: 'Detector model' }))
    await user.click(await screen.findByRole('option', { name: 'Koharu Layout HighRes' }))
    expect(onChange).not.toHaveBeenCalled()

    await user.click(screen.getByRole('combobox', { name: 'Recognizer model' }))
    await user.click(await screen.findByRole('option', { name: 'Baberu OCR' }))
    await waitFor(() =>
      expect(onChange).toHaveBeenLastCalledWith({
        ...base,
        recognizer: { model: 'baberu-ocr' },
      }),
    )

    await user.click(screen.getByRole('combobox', { name: 'Inpainter model' }))
    await user.click(await screen.findByRole('option', { name: 'PowerPaint' }))
    await waitFor(() =>
      expect(onChange).toHaveBeenLastCalledWith({
        ...base,
        inpainter: { ...base.inpainter, model: 'powerpaint' },
      }),
    )
  })

  it('changes the translator model through the model picker', async () => {
    const restore = withVirtualListMetrics()
    try {
      const { user, onChange } = await renderPipeline()
      const picker = screen.getByRole('button', { name: 'Translator model' })
      expect(picker).toHaveTextContent('Translator')

      await user.click(picker)
      const search = await screen.findByRole('combobox', { name: 'Search models' })
      await user.type(search, 'Other')
      const option = await screen.findByRole('option', {
        name: 'Use Other Translator from acme',
      })
      await user.click(option)

      await waitFor(() =>
        expect(onChange).toHaveBeenLastCalledWith({
          ...base,
          translator: { ...base.translator, model: 'acme/other' },
        }),
      )
    } finally {
      restore()
    }
  })

  it('toggles onomatopoeia and vision', async () => {
    const { user, onChange } = await renderPipeline()

    await user.click(screen.getByRole('switch', { name: 'Onomatopoeia' }))
    await waitFor(() =>
      expect(onChange).toHaveBeenLastCalledWith({
        ...base,
        detector: { ...base.detector, onomatopoeia: false },
      }),
    )

    await user.click(screen.getByRole('switch', { name: 'Vision' }))
    await waitFor(() =>
      expect(onChange).toHaveBeenLastCalledWith({
        ...base,
        translator: { ...base.translator, vision: false },
      }),
    )
  })

  it('chooses reasoning and the target language', async () => {
    const { user, onChange } = await renderPipeline()

    await user.click(screen.getByRole('combobox', { name: 'Reasoning' }))
    await user.click(await screen.findByRole('option', { name: 'High' }))
    await waitFor(() =>
      expect(onChange).toHaveBeenLastCalledWith({
        ...base,
        translator: { ...base.translator, reasoning: 'high' },
      }),
    )

    await user.click(screen.getByRole('combobox', { name: 'Target language' }))
    await user.click(await screen.findByRole('option', { name: 'Japanese' }))
    await waitFor(() =>
      expect(onChange).toHaveBeenLastCalledWith({
        ...base,
        translator: { ...base.translator, target: 'ja' },
      }),
    )
  })

  it('returns reasoning to the provider default', async () => {
    const value: PipelineConfig = {
      ...base,
      translator: { ...base.translator, reasoning: 'high' },
    }
    const { user, onChange } = await renderPipeline(vi.fn(), value)

    await user.click(screen.getByRole('combobox', { name: 'Reasoning' }))
    await user.click(await screen.findByRole('option', { name: 'Provider default' }))

    await waitFor(() =>
      expect(onChange).toHaveBeenLastCalledWith({
        ...value,
        translator: { ...value.translator, reasoning: null },
      }),
    )
  })

  it('types additional translation instructions', async () => {
    const { user, onChange } = await renderPipeline()

    const instructions = screen.getByLabelText('Additional instructions')
    await user.type(instructions, 'Keep names')

    await waitFor(() =>
      expect(onChange).toHaveBeenLastCalledWith({
        ...base,
        translator: { ...base.translator, instructions: 'Keep names' },
      }),
    )
  })

  it('commits mask dilation and detection thresholds under Advanced', async () => {
    const { user, onChange } = await renderPipeline()

    await user.click(screen.getByRole('button', { name: 'Advanced' }))

    const dilation = await screen.findByLabelText('Pixels')
    fireEvent.change(dilation, { target: { value: '12' } })
    fireEvent.blur(dilation)
    await waitFor(() =>
      expect(onChange).toHaveBeenLastCalledWith({
        ...base,
        detector: { ...base.detector, dilation: 12 },
      }),
    )

    const textThreshold = screen.getByLabelText('Text threshold')
    fireEvent.change(textThreshold, { target: { value: '0.5' } })
    fireEvent.blur(textThreshold)
    await waitFor(() =>
      expect(onChange).toHaveBeenLastCalledWith({
        ...base,
        detector: { ...base.detector, thresholds: { text: 0.5 } },
      }),
    )

    const onomatopoeiaThreshold = screen.getByLabelText('Onomatopoeia threshold')
    fireEvent.change(onomatopoeiaThreshold, { target: { value: '0.25' } })
    fireEvent.blur(onomatopoeiaThreshold)
    await waitFor(() =>
      expect(onChange).toHaveBeenLastCalledWith({
        ...base,
        detector: { ...base.detector, thresholds: { onomatopoeia: 0.25 } },
      }),
    )
  })

  it('offers to clear the server token when one is stored', async () => {
    const { user } = await renderPipeline(vi.fn(), base, true)

    const clear = await screen.findByRole('button', { name: 'Clear the server token' })
    await user.click(clear)

    await waitFor(() => expect(commands.setServerToken).toHaveBeenCalledWith(null))
  })
})
