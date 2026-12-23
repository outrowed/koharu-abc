import { QueryClientProvider } from '@tanstack/react-query'
import { act, fireEvent, render as testingRender, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { FillBar } from '@/components/editor/FillBar'
import { preferencesKey, queryClient } from '@/lib/queries'
import { useKoharuStore, type CanvasTool } from '@/lib/store'
import { commands, type Preferences } from '@koharu/ipc/protocol'

const area = { x: 10, y: 20, width: 100, height: 60 }

type InpainterConfig = NonNullable<Preferences['pipeline']['inpainter']>

function preferences(fill?: InpainterConfig['fill']): Preferences {
  return {
    pipeline: {
      inpainter: {
        model: 'lama',
        ...(fill ? { fill } : {}),
        prompt: 'Keep the art',
      },
    },
    renderer: {},
    agent: {},
    providers: {},
  }
}

beforeEach(() => {
  vi.spyOn(commands, 'getKeyboard').mockResolvedValue({})
})

function seed(fill?: InpainterConfig['fill']) {
  queryClient.setQueryData(preferencesKey, preferences(fill))
}

function show(tool: CanvasTool = 'marquee', withArea = true) {
  useKoharuStore.setState({ area: withArea ? area : null, tool })
}

function renderBar() {
  return testingRender(
    <QueryClientProvider client={queryClient}>
      <FillBar />
    </QueryClientProvider>,
  )
}

describe('FillBar', () => {
  it('shows only while an area is marked with a selection tool', () => {
    seed()
    show('select')
    const view = renderBar()
    expect(document.querySelector('[role="toolbar"][aria-label="Generative Fill"]')).not.toBeInTheDocument()

    act(() => show('lasso'))
    expect(document.querySelector('[role="toolbar"][aria-label="Generative Fill"]')!).toBeInTheDocument()

    act(() => show('magic_wand'))
    expect(document.querySelector('[role="toolbar"][aria-label="Generative Fill"]')!).toBeInTheDocument()

    act(() => show('lasso', false))
    expect(document.querySelector('[role="toolbar"][aria-label="Generative Fill"]')).not.toBeInTheDocument()
    view.unmount()
  })

  it('defaults the fill model to flux3-klein when preferences do not set one', () => {
    seed(undefined)
    show()
    renderBar()
    expect(document.querySelector('[role="combobox"][aria-label="Fill model"]')!).toHaveTextContent('FLUX.3 Klein')
  })

  it('uses the saved fill model and sends the typed prompt with Generate', async () => {
    seed('qwen-image')
    show()
    const fill = vi.spyOn(commands, 'fill').mockResolvedValue(1)
    renderBar()

    expect(document.querySelector('[role="combobox"][aria-label="Fill model"]')!).toHaveTextContent('Qwen-Image')
    const prompt = screen.getByLabelText('Describe what to add (optional)')
    fireEvent.change(prompt, { target: { value: '  a red apple  ' } })
    fireEvent.click(screen.getByText('Generate').closest('button')!)

    await waitFor(() => expect(fill).toHaveBeenCalledWith('a red apple', 'qwen-image'))
  })

  it('sends a null prompt when the field is blank and keeps the prompt after Generate', async () => {
    seed('flux3-klein')
    show()
    const fill = vi.spyOn(commands, 'fill').mockResolvedValue(1)
    renderBar()

    const prompt = screen.getByLabelText('Describe what to add (optional)')
    fireEvent.keyDown(prompt, { key: 'Enter' })
    await waitFor(() => expect(fill).toHaveBeenCalledWith(null, 'flux3-klein'))

    fireEvent.change(prompt, { target: { value: 'cats' } })
    fireEvent.click(screen.getByText('Generate').closest('button')!)
    await waitFor(() => expect(fill).toHaveBeenLastCalledWith('cats', 'flux3-klein'))
    expect(prompt).toHaveValue('cats')
  })

  it('does not submit on Enter while composing', () => {
    seed('flux3-klein')
    show()
    const fill = vi.spyOn(commands, 'fill').mockResolvedValue(1)
    renderBar()
    const prompt = screen.getByLabelText('Describe what to add (optional)')

    fireEvent.change(prompt, { target: { value: 'a' } })
    fireEvent.keyDown(prompt, { key: 'Enter', isComposing: true })

    expect(fill).not.toHaveBeenCalled()
  })

  it('hides the prompt for LaMa and sends the model with a null prompt', async () => {
    seed('lama')
    show()
    const fill = vi.spyOn(commands, 'fill').mockResolvedValue(1)
    renderBar()

    expect(screen.queryByLabelText('Describe what to add (optional)')).not.toBeInTheDocument()
    fireEvent.click(screen.getByText('Generate').closest('button')!)
    await waitFor(() => expect(fill).toHaveBeenCalledWith(null, 'lama'))
  })

  it('saves a changed fill model in the inpainter section without changing other fields', async () => {
    const prefs = preferences('flux3-klein')
    queryClient.setQueryData(preferencesKey, prefs)
    show()
    const save = vi.spyOn(commands, 'savePreferences').mockImplementation(async (next) => next)
    const user = userEvent.setup()
    renderBar()

    await user.click(document.querySelector('[role="combobox"][aria-label="Fill model"]')!)
    await user.click(await screen.findByRole('option', { name: 'LaMa' }))

    await waitFor(() => expect(save).toHaveBeenCalledTimes(1))
    expect(save.mock.calls[0]![0]).toEqual({
      ...prefs,
      pipeline: {
        ...prefs.pipeline,
        inpainter: { ...prefs.pipeline.inpainter, fill: 'lama' },
      },
    })
  })

  it('deselects the area and shows the keyboard hint on the Deselect control', async () => {
    seed()
    show()
    const deselect = vi.spyOn(commands, 'deselect').mockResolvedValue(null)
    renderBar()

    const button = document.querySelector('button[aria-label="Deselect"]')!
    fireEvent.click(button)
    await waitFor(() => expect(deselect).toHaveBeenCalledTimes(1))
  })
})
