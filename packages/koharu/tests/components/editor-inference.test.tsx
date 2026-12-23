import { QueryClientProvider } from '@tanstack/react-query'
import { act, fireEvent, render as testingRender, screen, waitFor } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

import { CanvasCommandBar } from '@/components/editor/CanvasCommandBar'
import { InferenceControl } from '@/components/editor/InferenceControl'
import { modelsKey, pageKey, preferencesKey, queryClient } from '@/lib/queries'
import { pipelineStages, useKoharuStore } from '@/lib/store'
import {
  commands,
  type Model,
  type Page,
  type Preferences,
  type Stage,
} from '@koharu/ipc/protocol'

// The picker virtualizes its list and derives visible rows from a measured scroll viewport,
// which jsdom does not lay out. Render every row so options are queryable.
vi.mock('@tanstack/react-virtual', () => ({
  useVirtualizer: ({ count }: { count: number }) => ({
    getTotalSize: () => count * 28,
    getVirtualItems: () =>
      Array.from({ length: count }, (_, index) => ({
        key: index,
        index,
        start: index * 28,
      })),
    measureElement: vi.fn(),
    scrollToIndex: vi.fn(),
  }),
}))

const models: Model[] = [
  { reference: 'acme/translator', name: 'Acme Translator', vendor: 'acme', images: true, tools: false },
  { reference: 'beta/translator', name: 'Beta Translator', vendor: 'beta', images: false, tools: false },
]

function preferences(overrides: Partial<Preferences> = {}): Preferences {
  return {
    pipeline: {
      translator: { model: 'acme/translator', target: 'en' },
      inpainter: { model: 'lama', fill: 'lama' },
    },
    renderer: {},
    agent: {},
    providers: {},
    ...overrides,
  }
}

function seed(prefs: Preferences = preferences()) {
  queryClient.setQueryData(preferencesKey, prefs)
  queryClient.setQueryData(modelsKey, models)
}

function renderControl(options: {
  onRun?: (scope: 'project' | 'selected-pages', stages: Stage[]) => void
  disabled?: boolean
} = {}) {
  const onRun = options.onRun ?? vi.fn()
  testingRender(
    <QueryClientProvider client={queryClient}>
      <InferenceControl onRun={onRun} disabled={options.disabled ?? false} />
    </QueryClientProvider>,
  )
  return { onRun }
}

async function openSettings() {
  fireEvent.click(screen.getByRole('button', { name: 'Processing settings' }))
  return screen.findByRole('button', { name: /Model / })
}

describe('InferenceControl', () => {
  it('shows the model and defaults, and runs the configured scope and stages', async () => {
    seed()
    vi.spyOn(commands, 'listModels').mockResolvedValue(models)
    const { onRun } = renderControl()
    expect(screen.getByRole('button', { name: 'Processing settings' })).toHaveTextContent(
      'Acme Translator',
    )
    expect(screen.getByRole('button', { name: 'Run processing' })).toBeInTheDocument()

    fireEvent.click(screen.getByRole('button', { name: 'Run processing' }))

    expect(onRun).toHaveBeenCalledWith('project', pipelineStages)
  })

  it('disables Run while disabled unless a job is running', () => {
    seed()
    renderControl({ disabled: true })
    expect(screen.getByRole('button', { name: 'Run processing' })).toBeDisabled()
  })

  it('selects the entire project or selected pages and disables an empty selection', async () => {
    seed()
    useKoharuStore.setState({ processingScope: 'project', selectedPages: [] })
    renderControl()

    await openSettings()
    expect(screen.getByRole('button', { name: /Scope Project/ })).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: /Scope Project/ }))

    const selected = screen.getByRole('button', { name: /Selected pages/ })
    expect(selected).toBeDisabled()
    expect(screen.getByText('Select pages first')).toBeInTheDocument()

    fireEvent.click(screen.getByRole('button', { name: 'Back' }))
    fireEvent.click(screen.getByRole('button', { name: /Scope Project/ }))
    fireEvent.click(screen.getByRole('button', { name: /Entire project/ }))
    expect(useKoharuStore.getState().processingScope).toBe('project')
    expect(screen.getByRole('button', { name: /Model / })).toBeInTheDocument()
  })

  it('chooses selected-pages scope when pages are selected and closes the drill-down', async () => {
    seed()
    useKoharuStore.setState({ processingScope: 'project', selectedPages: ['p1', 'p2'] })
    const { onRun } = renderControl()

    await openSettings()
    fireEvent.click(screen.getByRole('button', { name: /Scope Project/ }))
    const selected = screen.getByRole('button', { name: /Selected pages/ })
    expect(selected).toBeEnabled()
    expect(screen.getByText('2 selected pages')).toBeInTheDocument()
    fireEvent.click(selected)

    expect(useKoharuStore.getState().processingScope).toBe('selected-pages')
    expect(screen.getByRole('button', { name: /Scope Selection/ })).toBeInTheDocument()

    fireEvent.click(screen.getByRole('button', { name: 'Run processing' }))
    expect(onRun).toHaveBeenCalledWith('selected-pages', pipelineStages)
  })

  it('disables Run when the scope is selected pages without a selection', () => {
    seed()
    useKoharuStore.setState({ processingScope: 'selected-pages', selectedPages: [] })
    renderControl()
    expect(screen.getByRole('button', { name: 'Run processing' })).toBeDisabled()
  })

  it('toggles pipeline stages, keeping at least one and restoring pipeline order', async () => {
    seed()
    useKoharuStore.setState({ processingStages: [...pipelineStages] })
    renderControl()

    await openSettings()
    expect(screen.getByRole('button', { name: /Stages 4 stages/ })).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: /Stages 4 stages/ }))

    const detect = screen.getByRole('button', { name: /Detection/ })
    expect(detect).toHaveAttribute('aria-pressed', 'true')
    fireEvent.click(detect)
    expect(useKoharuStore.getState().processingStages).toEqual([
      'recognize',
      'inpaint',
      'translate',
    ])

    // Toggling off the last stage keeps it on.
    fireEvent.click(screen.getByRole('button', { name: /Translation/ }))
    fireEvent.click(screen.getByRole('button', { name: /Inpainting/ }))
    expect(useKoharuStore.getState().processingStages).toEqual(['recognize'])
    fireEvent.click(screen.getByRole('button', { name: /OCR/ }))
    expect(useKoharuStore.getState().processingStages).toEqual(['recognize'])

    // Adding a stage restores pipeline order.
    fireEvent.click(screen.getByRole('button', { name: /Detection/ }))
    expect(useKoharuStore.getState().processingStages).toEqual(['detect', 'recognize'])
    fireEvent.click(screen.getByRole('button', { name: /Translation/ }))
    expect(useKoharuStore.getState().processingStages).toEqual([
      'detect',
      'recognize',
      'translate',
    ])
  })

  it('opens settings from the menu', async () => {
    seed()
    renderControl()

    await openSettings()
    fireEvent.click(screen.getByRole('button', { name: 'Settings' }))
    expect(useKoharuStore.getState().settingsOpen).toBe(true)
  })

  it('saves a chosen translator model through preferences, keeping sibling fields', async () => {
    const prefs = preferences()
    seed(prefs)
    vi.spyOn(commands, 'listModels').mockResolvedValue(models)
    const save = vi.spyOn(commands, 'savePreferences').mockImplementation(async (next) => next)
    renderControl()

    await openSettings()
    fireEvent.click(screen.getByRole('button', { name: /Model Acme Translator/ }))
    fireEvent.click(await screen.findByRole('option', { name: 'Use Beta Translator from beta' }))

    await waitFor(() => expect(save).toHaveBeenCalledTimes(1))
    expect(save.mock.calls[0]![0]).toEqual({
      ...prefs,
      pipeline: { ...prefs.pipeline, translator: { model: 'beta/translator', target: 'en' } },
    })
  })

  it('does not save when the same model is chosen again', async () => {
    seed()
    vi.spyOn(commands, 'listModels').mockResolvedValue(models)
    const save = vi.spyOn(commands, 'savePreferences').mockImplementation(async (next) => next)
    renderControl()

    await openSettings()
    fireEvent.click(screen.getByRole('button', { name: /Model Acme Translator/ }))
    fireEvent.click(await screen.findByRole('option', { name: 'Use Acme Translator from acme' }))

    expect(save).not.toHaveBeenCalled()
    expect(screen.getByRole('button', { name: /Model / })).toBeInTheDocument()
  })

  it('saves a chosen output language through preferences', async () => {
    const prefs = preferences()
    seed(prefs)
    vi.spyOn(commands, 'listModels').mockResolvedValue(models)
    const save = vi.spyOn(commands, 'savePreferences').mockImplementation(async (next) => next)
    renderControl()

    await openSettings()
    fireEvent.click(screen.getByRole('button', { name: /Output English/ }))
    fireEvent.click(await screen.findByRole('option', { name: 'Japanese' }))

    await waitFor(() => expect(save).toHaveBeenCalledTimes(1))
    expect(save.mock.calls[0]![0].pipeline.translator).toEqual({
      model: 'acme/translator',
      target: 'ja',
    })
  })

  it('shows an unset output language and no-model label before preferences and models load', async () => {
    queryClient.removeQueries({ queryKey: preferencesKey })
    queryClient.removeQueries({ queryKey: modelsKey })
    vi.spyOn(commands, 'getPreferences').mockReturnValue(new Promise(() => undefined))
    vi.spyOn(commands, 'listModels').mockReturnValue(new Promise(() => undefined))
    testingRender(
      <QueryClientProvider client={queryClient}>
        <InferenceControl onRun={vi.fn()} disabled={false} />
      </QueryClientProvider>,
    )

    expect(screen.getByRole('button', { name: 'Processing settings' })).toHaveTextContent(
      'No model',
    )
    fireEvent.click(screen.getByRole('button', { name: 'Processing settings' }))
    expect(await screen.findByRole('button', { name: /Model No model/ })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Output Not set' })).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'Output Not set' }))
    expect(screen.queryByRole('combobox', { name: 'Search languages' })).not.toBeInTheDocument()
  })

  it('stops a running pipeline and shows Stop while a job runs', async () => {
    seed()
    useKoharuStore.setState({
      jobs: {
        '7': {
          id: 7,
          state: 'running',
          completed: 1,
          total: 3,
          stage: 'inpaint',
          page: 'p1',
          error: null,
          failed: [],
        },
      },
    })
    const stop = vi.spyOn(commands, 'stopPipeline').mockResolvedValue(null)
    renderControl({ disabled: true })

    const button = screen.getByRole('button', { name: 'Stop processing' })
    expect(button).toBeEnabled()
    fireEvent.click(button)

    await waitFor(() => expect(stop).toHaveBeenCalledTimes(1))
  })

  it('breaks a running/stopped tie in favor of running, as the activity shows', async () => {
    seed()
    useKoharuStore.setState({
      jobs: {
        '1': {
          id: 1,
          state: 'done',
          completed: 1,
          total: 1,
          stage: null,
          page: null,
          error: null,
          failed: [],
        },
        '2': {
          id: 2,
          state: 'running',
          completed: 0,
          total: 1,
          stage: null,
          page: null,
          error: null,
          failed: [],
        },
      },
    })
    renderControl()
    expect(screen.getByRole('button', { name: 'Stop processing' })).toBeInTheDocument()
  })

  it('treats a selection model match as a no-op in the output picker when disabled by a running job', async () => {
    seed()
    vi.spyOn(commands, 'listModels').mockResolvedValue(models)
    useKoharuStore.setState({
      jobs: {
        '1': {
          id: 1,
          state: 'running',
          completed: 0,
          total: 1,
          stage: null,
          page: null,
          error: null,
          failed: [],
        },
      },
    })
    testingRender(
      <QueryClientProvider client={queryClient}>
        <InferenceControl onRun={vi.fn()} disabled={false} />
      </QueryClientProvider>,
    )

    fireEvent.click(screen.getByRole('button', { name: 'Processing settings' }))
    fireEvent.click(screen.getByRole('button', { name: /Model Acme Translator/ }))
    const editor = await screen.findByRole('combobox', { name: 'Search models' })
    expect(editor).toHaveAttribute('readonly')
    act(() => {
      useKoharuStore.setState({ jobs: {} })
    })
  })

  it('sends the selected target and stages in pipeline order through CanvasCommandBar', async () => {
    seed()
    queryClient.setQueryData(pageKey, {
      id: 'p1',
      size: { width: 100, height: 100 },
      background: null,
      layers: [],
    } satisfies Page)
    useKoharuStore.setState({
      processingScope: 'selected-pages',
      processingStages: ['translate', 'detect'],
      selectedPages: ['p1'],
    })
    vi.spyOn(commands, 'listModels').mockResolvedValue(models)
    const runPipeline = vi.spyOn(commands, 'runPipeline').mockResolvedValue(1)

    testingRender(
      <QueryClientProvider client={queryClient}>
        <CanvasCommandBar />
      </QueryClientProvider>,
    )
    fireEvent.click(screen.getByRole('button', { name: 'Run processing' }))

    await waitFor(() =>
      expect(runPipeline).toHaveBeenCalledWith({ pages: ['p1'] }, ['detect', 'translate']),
    )
  })

  it('runs the whole project from CanvasCommandBar when no pages are selected', async () => {
    seed()
    queryClient.setQueryData(pageKey, {
      id: 'p1',
      size: { width: 100, height: 100 },
      background: null,
      layers: [],
    } satisfies Page)
    useKoharuStore.setState({
      processingScope: 'project',
      processingStages: [...pipelineStages],
    })
    vi.spyOn(commands, 'listModels').mockResolvedValue(models)
    const runPipeline = vi.spyOn(commands, 'runPipeline').mockResolvedValue(1)

    testingRender(
      <QueryClientProvider client={queryClient}>
        <CanvasCommandBar />
      </QueryClientProvider>,
    )
    fireEvent.click(screen.getByRole('button', { name: 'Run processing' }))

    await waitFor(() =>
      expect(runPipeline).toHaveBeenCalledWith('project', [...pipelineStages]),
    )
  })
})
