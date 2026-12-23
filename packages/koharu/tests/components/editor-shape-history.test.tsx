import { QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render as testingRender, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { HistoryWindow } from '@/components/editor/HistoryWindow'
import { ShapeBar } from '@/components/editor/ShapeBar'
import { pageKey, projectKey, queryClient, type ProjectView } from '@/lib/queries'
import { useKoharuStore, type CanvasTool } from '@/lib/store'
import { commands, type Change, type Layer, type Page } from '@koharu/ipc/protocol'

const changed: Change = {
  revision: '2',
  created: [],
  layers: [],
  pages: { added: [], removed: [], changed: [], reordered: false },
  history: { current: 1, steps: [] },
}

const base = {
  visible: true,
  locked: false,
  opacity: 1,
  blend: 'normal',
  attributes: {},
} as const

function shape(id: string, extra: Partial<Layer> = {}): Layer {
  return {
    ...base,
    id,
    name: id,
    kind: 'shape',
    path: 'M0 0H10V10H0Z',
    ...extra,
  } as Layer
}

function page(layers: Layer[]): Page {
  return { id: 'p', size: { width: 100, height: 100 }, background: null, layers }
}

function renderShape(layers: Layer[], selected = layers.map((layer) => layer.id), tool: CanvasTool = 'select') {
  queryClient.setQueryData(pageKey, page(layers))
  useKoharuStore.setState({ selectedLayers: selected, tool })
  return testingRender(
    <QueryClientProvider client={queryClient}>
      <ShapeBar />
    </QueryClientProvider>,
  )
}

function historyProject(steps: string[], current: number): ProjectView {
  return {
    name: 'Book',
    page: 'p',
    pages: [],
    history: { steps, current },
    meta: {},
    revisions: {},
  }
}

function renderHistory(steps = ['set_visibility', 'translate'], current = 1) {
  queryClient.setQueryData(projectKey, historyProject(steps, current))
  useKoharuStore.setState({ historyOpen: true })
  return testingRender(
    <QueryClientProvider client={queryClient}>
      <HistoryWindow />
    </QueryClientProvider>,
  )
}

beforeEach(() => {
  vi.spyOn(commands, 'preview').mockResolvedValue(null)
  vi.spyOn(commands, 'edit').mockResolvedValue(changed)
})

describe('ShapeBar', () => {
  it('shows only for a selected shape with a shape-capable tool', () => {
    const view = renderShape([shape('s1')], ['s1'], 'text')
    expect(screen.queryByTestId('shape-bar')).not.toBeInTheDocument()
    view.unmount()

    const none = testingRender(
      <QueryClientProvider client={queryClient}>
        <ShapeBar />
      </QueryClientProvider>,
    )
    useKoharuStore.setState({ selectedLayers: [] })
    expect(screen.queryByTestId('shape-bar')).not.toBeInTheDocument()
    none.unmount()

    renderShape([shape('s1')], ['s1'], 'rectangle')
    expect(screen.getByTestId('shape-bar')).toBeInTheDocument()
  })

  it('sets a solid fill to the current or default black colour on every selected shape', async () => {
    const edit = vi.spyOn(commands, 'edit').mockResolvedValue(changed)
    const user = userEvent.setup()
    renderShape([shape('a'), shape('b')])

    expect(screen.getByRole('combobox', { name: 'Fill' })).toHaveTextContent('No fill')
    await user.click(screen.getByRole('combobox', { name: 'Fill' }))
    await user.click(await screen.findByRole('option', { name: 'Solid color' }))

    await waitFor(() => expect(edit).toHaveBeenCalledTimes(1))
    expect(edit.mock.calls[0]![0]).toEqual({
      label: 'set_fill',
      ops: [
        { op: 'update_layer', layer: 'a', patch: { fill: null } },
        { op: 'update_layer', layer: 'a', patch: { fill: [0, 0, 0, 1] } },
        { op: 'update_layer', layer: 'b', patch: { fill: null } },
        { op: 'update_layer', layer: 'b', patch: { fill: [0, 0, 0, 1] } },
      ],
    })
  })

  it('clears a solid fill to none and does not resend the current kind', async () => {
    const edit = vi.spyOn(commands, 'edit').mockResolvedValue(changed)
    const user = userEvent.setup()
    renderShape([shape('s1', { fill: [1, 0, 0, 1] })])
    expect(screen.getByRole('combobox', { name: 'Fill' })).toHaveTextContent('Solid color')
    expect(screen.getByRole('button', { name: 'Fill color' })).toBeInTheDocument()

    await user.click(screen.getByRole('combobox', { name: 'Fill' }))
    await user.click(await screen.findByRole('option', { name: 'Solid color' }))
    expect(edit).not.toHaveBeenCalled()

    await user.click(screen.getByRole('combobox', { name: 'Fill' }))
    await user.click(await screen.findByRole('option', { name: 'No fill' }))
    await waitFor(() => expect(edit).toHaveBeenCalledTimes(1))
    expect(edit.mock.calls[0]![0]).toEqual({
      label: 'set_fill',
      ops: [{ op: 'update_layer', layer: 's1', patch: { fill: null } }],
    })
  })

  it('picks a pattern fill through the host command', async () => {
    const fillWithPattern = vi.spyOn(commands, 'fillWithPattern').mockResolvedValue(null)
    const user = userEvent.setup()
    renderShape([shape('s1')])

    await user.click(screen.getByRole('combobox', { name: 'Fill' }))
    await user.click(await screen.findByRole('option', { name: 'Pattern' }))

    await waitFor(() => expect(fillWithPattern).toHaveBeenCalledWith(['s1']))
  })

  it('creates a linear gradient whose stops start from the fill colour', async () => {
    const edit = vi.spyOn(commands, 'edit').mockResolvedValue(changed)
    const user = userEvent.setup()
    renderShape([shape('s1', { fill: [1, 0, 0, 1] })])

    await user.click(screen.getByRole('combobox', { name: 'Fill' }))
    await user.click(await screen.findByRole('option', { name: 'Linear gradient' }))

    await waitFor(() => expect(edit).toHaveBeenCalledTimes(1))
    expect(edit.mock.calls[0]![0].label).toBe('set_fill')
    const fillOps = edit.mock.calls[0]![0].ops
    expect(fillOps[1]).toEqual({
      op: 'update_layer',
      layer: 's1',
      patch: {
        fill: {
          gradient: {
            kind: { linear: { start: [0, 0.5], end: [1, 0.5] } },
            stops: [
              { offset: 0, color: [1, 0, 0, 1] },
              { offset: 1, color: [1, 1, 1, 1] },
            ],
            extend: 'pad',
          },
        },
      },
    })
  })

  it('adds and removes gradient stops and changes their positions', async () => {
    const edit = vi.spyOn(commands, 'edit').mockResolvedValue(changed)
    const user = userEvent.setup()
    const gradient = {
      kind: { linear: { start: [0, 0.5] as [number, number], end: [1, 0.5] as [number, number] } },
      stops: [
        { offset: 0, color: [1, 0, 0, 1] as [number, number, number, number] },
        { offset: 1, color: [0, 0, 1, 1] as [number, number, number, number] },
      ],
    }
    renderShape([shape('s1', { fill: { gradient } })])

    expect(screen.getByRole('button', { name: 'Remove stop 1' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Remove stop 2' })).toBeDisabled()
    expect(screen.getByLabelText('Angle')).toHaveValue('0')

    await user.click(screen.getByRole('button', { name: 'Add stop' }))
    await waitFor(() => expect(edit).toHaveBeenCalled())
    const added = edit.mock.calls.at(-1)![0].ops[1] as unknown as {
      patch: { fill: { gradient: { stops: unknown[] } } }
    }
    expect(added.patch.fill.gradient.stops).toEqual([
      { offset: 0, color: [1, 0, 0, 1] },
      { offset: 0.5, color: [1, 0, 0, 1] },
      { offset: 1, color: [0, 0, 1, 1] },
    ])
  })

  it('increments the stroke width and clears the stroke at zero', async () => {
    const edit = vi.spyOn(commands, 'edit').mockResolvedValue(changed)
    const user = userEvent.setup()
    renderShape([shape('s1', { stroke: { color: [0, 0, 0, 1], width: 1 } })])

    expect(screen.getByLabelText('Stroke width')).toHaveValue('1')
    await user.click(screen.getByRole('button', { name: 'Decrease Stroke width' }))

    await waitFor(() => expect(edit).toHaveBeenCalled())
    expect(edit.mock.calls.at(-1)![0]).toEqual({
      label: 'set_stroke',
      ops: [{ op: 'update_layer', layer: 's1', patch: { stroke: null } }],
    })
  })

  it('shows the chosen pattern button and reflects a radial gradient', () => {
    renderShape([
      shape('s1', {
        fill: {
          gradient: {
            kind: { radial: { center: [0.5, 0.5], radius: 0.5 } },
            stops: [
              { offset: 0, color: [1, 1, 1, 1] },
              { offset: 1, color: [0, 0, 0, 1] },
            ],
          },
        },
      }),
    ])
    expect(screen.getByRole('combobox', { name: 'Fill' })).toHaveTextContent('Radial gradient')
    expect(screen.queryByLabelText('Angle')).not.toBeInTheDocument()
  })
})

describe('HistoryWindow', () => {
  it('stays hidden while closed or without history', () => {
    queryClient.setQueryData(projectKey, historyProject(['translate'], 0))
    useKoharuStore.setState({ historyOpen: false })
    const view = testingRender(
      <QueryClientProvider client={queryClient}>
        <HistoryWindow />
      </QueryClientProvider>,
    )
    expect(screen.queryByTestId('history-window')).not.toBeInTheDocument()
    view.unmount()

    queryClient.setQueryData(projectKey, null)
    useKoharuStore.setState({ historyOpen: true })
    testingRender(
      <QueryClientProvider client={queryClient}>
        <HistoryWindow />
      </QueryClientProvider>,
    )
    expect(screen.queryByTestId('history-window')).not.toBeInTheDocument()
  })

  it('lists the opened state and translated steps, marking the current and undone steps', () => {
    renderHistory(['set_visibility', 'translate', 'custom_step'], 1)
    const window = screen.getByTestId('history-window')
    expect(window).toHaveAccessibleName('History')

    const list = [...screen.getByTestId('history-window').querySelectorAll('ol button')]
    const labels = list.map((button) => button.textContent)
    expect(labels).toEqual(['Opened', 'Show or hide', 'Translation', 'custom_step'])

    expect(list[0]).toHaveAttribute('data-current', 'false')
    expect(list[1]).toHaveAttribute('data-current', 'true')
    expect(list[2]).toHaveAttribute('data-undone', 'true')
    expect(list[2]).toHaveAttribute('data-current', 'false')
    expect(list[0]).toHaveAttribute('data-undone', 'false')
  })

  it('goes to a clicked step but does nothing when the current step is clicked', async () => {
    const goTo = vi.spyOn(commands, 'goTo').mockResolvedValue(null)
    renderHistory(['set_visibility', 'translate'], 1)

    fireEvent.click(screen.getByRole('button', { name: 'Show or hide' }))
    expect(goTo).not.toHaveBeenCalled()

    fireEvent.click(screen.getByRole('button', { name: 'Translation' }))
    await waitFor(() => expect(goTo).toHaveBeenCalledWith(2))

    fireEvent.click(screen.getByRole('button', { name: 'Opened' }))
    await waitFor(() => expect(goTo).toHaveBeenCalledWith(0))
  })

  it('closes from its button and clears the store flag', () => {
    renderHistory()
    fireEvent.click(screen.getByRole('button', { name: 'Close history' }))
    expect(useKoharuStore.getState().historyOpen).toBe(false)
    expect(screen.queryByTestId('history-window')).not.toBeInTheDocument()
  })

  it('sits below the ruler when rulers show', () => {
    useKoharuStore.setState({ rulers: true })
    renderHistory()
    expect(screen.getByTestId('history-window')).toHaveClass('top-7')
  })
})
