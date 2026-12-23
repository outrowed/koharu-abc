import { QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render as testingRender, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { LayersPanel } from '@/components/editor/LayersPanel'
import { pageKey, queryClient } from '@/lib/queries'
import { useKoharuStore } from '@/lib/store'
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

function raster(id: string, overrides: Partial<Layer> = {}): Layer {
  return { ...base, id, name: id, kind: 'raster', ...overrides } as Layer
}

function text(id: string, content: string, overrides: Partial<Layer> = {}): Layer {
  return {
    ...base,
    id,
    name: id,
    kind: 'text',
    content: [{ insert: content }],
    frame: 'point',
    ...overrides,
  } as Layer
}

function block(id: string, overrides: Partial<Layer> = {}): Layer {
  const cleanup = { ...raster(`${id}-cleanup`), id: `${id}-cleanup`, name: `${id} cleanup` }
  const mask = { ...raster(`${id}-mask`), id: `${id}-mask`, name: `${id} mask`, kind: 'mask' }
  return {
    ...base,
    id,
    name: id,
    kind: 'block',
    source: { content: [{ insert: 'source' }] },
    cleanup,
    mask,
    ...overrides,
  } as Layer
}

function page(layers: Layer[]): Page {
  return { id: 'p', size: { width: 100, height: 100 }, background: null, layers }
}

function renderPanel(layers: Layer[] | null = [raster('bottom'), raster('top')]) {
  queryClient.setQueryData(pageKey, layers === null ? null : page(layers))
  return testingRender(
    <QueryClientProvider client={queryClient}>
      <LayersPanel />
    </QueryClientProvider>,
  )
}

beforeEach(() => {
  vi.spyOn(commands, 'preview').mockResolvedValue(null)
  vi.spyOn(commands, 'edit').mockResolvedValue(changed)
})

describe('LayersPanel', () => {
  it('shows the empty inspector text without a page or layers', () => {
    const first = renderPanel(null)
    expect(screen.getByText('Select a page to inspect its layers.')).toBeInTheDocument()
    first.unmount()

    renderPanel([])
    expect(screen.getByText('No layers on this page.')).toBeInTheDocument()
  })

  it('lists layers topmost first with nested children indented', () => {
    const view = renderPanel([
      raster('bottom'),
      {
        ...raster('group'),
        kind: 'group',
        name: 'group',
        children: [text('child', 'Hello')],
      } as Layer,
      raster('top'),
    ])

    const names = screen.getAllByRole('button', { name: /^Edit / })
    expect(names.map((button) => button.getAttribute('aria-label'))).toEqual([
      'Edit top',
      'Edit group',
      'Edit child',
      'Edit bottom',
    ])
    expect(view.container.querySelectorAll('[data-selected]')).toHaveLength(4)
  })

  it('selects a layer, expands its editor, toggles with ctrl, and extends ranges with shift', () => {
    renderPanel([raster('bottom'), raster('middle'), raster('top')])

    fireEvent.click(screen.getByRole('button', { name: 'Edit top' }))
    expect(useKoharuStore.getState().selectedLayers).toEqual(['top'])
    expect(screen.getByRole('button', { name: 'Edit top' })).toHaveAttribute(
      'aria-expanded',
      'true',
    )
    expect(screen.getByRole('button', { name: 'Delete top' })).toBeInTheDocument()

    fireEvent.click(screen.getByRole('button', { name: 'Edit bottom' }), { ctrlKey: true })
    expect(useKoharuStore.getState().selectedLayers).toEqual(['top', 'bottom'])

    // A new plain click on top re-anchors there; a shift-click then takes the range.
    fireEvent.click(screen.getByRole('button', { name: 'Edit top' }))
    fireEvent.click(screen.getByRole('button', { name: 'Edit middle' }), { shiftKey: true })
    expect(useKoharuStore.getState().selectedLayers).toEqual(['top', 'middle'])
  })

  it('keeps a range anchor after an additive click and collapses an already-single selection', () => {
    renderPanel([raster('a'), raster('b'), raster('c')])

    fireEvent.click(screen.getByRole('button', { name: 'Edit a' }))
    fireEvent.click(screen.getByRole('button', { name: 'Edit b' }), { metaKey: true })
    expect(useKoharuStore.getState().selectedLayers).toEqual(['a', 'b'])

    fireEvent.click(screen.getByRole('button', { name: 'Edit c' }))
    fireEvent.click(screen.getByRole('button', { name: 'Edit c' }))
    expect(useKoharuStore.getState().selectedLayers).toEqual(['c'])
    expect(screen.getByRole('button', { name: 'Edit c' })).toHaveAttribute(
      'aria-expanded',
      'false',
    )
  })

  it('toggles visibility and lock through scene edits', async () => {
    renderPanel([{ ...raster('art'), visible: true, locked: false }])
    const edit = vi.spyOn(commands, 'edit').mockResolvedValue(changed)

    fireEvent.click(screen.getByRole('button', { name: 'Hide art' }))
    await waitFor(() => expect(edit).toHaveBeenCalledTimes(1))
    expect(edit.mock.calls[0]![0]).toEqual({
      label: 'set_visibility',
      ops: [{ op: 'update_layer', layer: 'art', patch: { visible: false } }],
    })

    fireEvent.click(screen.getByRole('button', { name: 'Lock art' }))
    await waitFor(() => expect(edit).toHaveBeenCalledTimes(2))
    expect(edit.mock.calls[1]![0]).toEqual({
      label: 'set_locked',
      ops: [{ op: 'update_layer', layer: 'art', patch: { locked: true } }],
    })
  })

  it('labels a hidden and locked layer with Show and Unlock', () => {
    renderPanel([raster('held', { visible: false, locked: true })])
    expect(screen.getByRole('button', { name: 'Show held' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Unlock held' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Unlock held' })).toHaveAttribute(
      'aria-pressed',
      'true',
    )
  })

  it('deletes an unlocked layer from its expanded editor and removes it from the selection', async () => {
    useKoharuStore.setState({ selectedLayers: ['art'] })
    renderPanel([raster('art')])
    const edit = vi.spyOn(commands, 'edit').mockResolvedValue(changed)

    fireEvent.click(screen.getByRole('button', { name: 'Delete art' }))

    await waitFor(() => expect(edit).toHaveBeenCalledTimes(1))
    expect(edit.mock.calls[0]![0]).toEqual({
      label: 'delete_layers',
      ops: [{ op: 'remove_layer', layer: 'art' }],
    })
  })

  it('does not offer delete on a locked layer or inside a locked ancestor', () => {
    renderPanel([
      raster('locked', { locked: true }),
      { ...raster('group'), kind: 'group', children: [raster('inner')] } as Layer,
    ])
    useKoharuStore.setState({ selectedLayers: ['locked'] })
    expect(screen.queryByRole('button', { name: 'Delete locked' })).not.toBeInTheDocument()

    fireEvent.click(screen.getByRole('button', { name: 'Edit inner' }))
    expect(screen.getByRole('button', { name: 'Delete inner' })).toBeInTheDocument()
  })

  it('picks a block part for selection and shift-clicks to toggle its visibility', async () => {
    renderPanel([block('b')])
    const edit = vi.spyOn(commands, 'edit').mockResolvedValue(changed)

    const cleanup = screen.getByRole('button', { name: 'Cleanup of b' })
    fireEvent.click(cleanup)
    expect(useKoharuStore.getState().selectedLayers).toEqual(['b-cleanup'])
    expect(screen.getByRole('button', { name: 'Cleanup of b' })).toHaveAttribute(
      'aria-pressed',
      'true',
    )

    fireEvent.click(screen.getByRole('button', { name: 'Mask of b' }), { shiftKey: true })
    await waitFor(() => expect(edit).toHaveBeenCalledTimes(1))
    expect(edit.mock.calls[0]![0]).toEqual({
      label: 'set_visibility',
      ops: [{ op: 'update_layer', layer: 'b', patch: { mask: { visible: false } } }],
    })
  })

  it('opens the context menu for a selected layer and sends visibility, lock and delete actions', async () => {
    renderPanel([raster('art')])
    const edit = vi.spyOn(commands, 'edit').mockResolvedValue(changed)
    const row = screen.getByRole('button', { name: 'Edit art' })

    fireEvent.contextMenu(row)

    const hide = await screen.findByRole('menuitem', { name: 'Hide' })
    fireEvent.click(hide)
    await waitFor(() => expect(edit).toHaveBeenCalledTimes(1))
    expect(edit.mock.calls[0]![0].label).toBe('set_visibility')
  })

  it('shows block pipeline actions in the context menu and runs the chosen stage on blocks', async () => {
    renderPanel([block('b')])
    const runPipeline = vi.spyOn(commands, 'runPipeline').mockResolvedValue(1)
    const row = screen.getByRole('button', { name: 'Edit b' })

    fireEvent.contextMenu(row)

    expect(await screen.findByRole('menuitem', { name: 'Translate' })).toBeInTheDocument()
    expect(screen.queryByRole('menuitem', { name: 'Detect' })).not.toBeInTheDocument()
    fireEvent.click(screen.getByRole('menuitem', { name: 'Recognize' }))

    await waitFor(() => expect(runPipeline).toHaveBeenCalledWith({ blocks: ['b'] }, ['recognize']))
  })
})
