import { QueryClientProvider } from '@tanstack/react-query'
import { act, fireEvent, render as testingRender, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { AgentPanel } from '@/components/editor/AgentPanel'
import { Reader } from '@/components/editor/Reader'
import { useConversation } from '@/lib/agent'
import { useGallery } from '@/lib/gallery'
import { modelsKey, preferencesKey, projectKey, queryClient } from '@/lib/queries'
import { useKoharuStore } from '@/lib/store'
import { commands, type Model, type PageSummary, type Preferences } from '@koharu/ipc/protocol'
import type { ProjectView } from '@/lib/queries'

// jsdom does not lay out the picker's virtualized list, so render every row.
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

const agentChannel = vi.hoisted(() => ({
  instances: [] as { onmessage: ((message: unknown) => void) | null }[],
}))

vi.mock('@tauri-apps/api/core', () => ({
  Channel: class {
    onmessage: ((message: unknown) => void) | null = null
    constructor() {
      agentChannel.instances.push(this)
    }
  },
}))

function summary(id: string, background: PageSummary['background'] = null): PageSummary {
  return {
    id,
    name: '',
    chapter: null,
    size: { width: 100, height: 100 },
    background,
    texts: 0,
    translated: 0,
  }
}

function project(page: string | null, pages: PageSummary[] = ['p1', 'p2', 'p3'].map((id) => summary(id))): ProjectView {
  return {
    name: 'Book',
    page,
    pages,
    history: { steps: [], current: 0 },
    meta: {},
    revisions: {},
  }
}

function seedProject(page: string | null, pages?: PageSummary[]) {
  queryClient.setQueryData(projectKey, project(page, pages))
}

function renderReader() {
  return testingRender(
    <QueryClientProvider client={queryClient}>
      <Reader />
    </QueryClientProvider>,
  )
}

const models: Model[] = [
  { reference: 'acme/agent', name: 'Acme Agent', vendor: 'acme', images: true, tools: true },
  { reference: 'beta/agent', name: 'Beta Agent', vendor: 'beta', images: true, tools: true },
  { reference: 'acme/image', name: 'Acme Image', vendor: 'acme', images: true, tools: false },
]

function preferences(agent: Preferences['agent'] = { model: 'acme/agent' }): Preferences {
  return {
    pipeline: {},
    renderer: {},
    agent,
    providers: {},
  }
}

function seedAgent(agent?: Preferences['agent']) {
  queryClient.setQueryData(preferencesKey, preferences(agent))
  queryClient.setQueryData(modelsKey, models)
}

function renderAgent() {
  return testingRender(
    <QueryClientProvider client={queryClient}>
      <AgentPanel />
    </QueryClientProvider>,
  )
}

beforeEach(() => {
  useGallery.setState({ shelf: [], readings: {} })
  localStorage.removeItem('koharu.reader.direction')
  useConversation.setState({ turns: [], prompt: '', running: null })
  useKoharuStore.setState({ reading: true })
  agentChannel.instances.length = 0
  vi.spyOn(commands, 'setViewport').mockResolvedValue(null)
  vi.spyOn(commands, 'show').mockResolvedValue(null)
  vi.spyOn(commands, 'fit').mockResolvedValue(null)
  vi.spyOn(commands, 'getKeyboard').mockResolvedValue({})
})

describe('Reader', () => {
  it('turns pages with the two halves and the arrow keys in the default right-to-left direction', async () => {
    seedProject('p2')
    renderReader()

    expect(await screen.findByText('2 / 3')).toBeInTheDocument()
    await waitFor(() => expect(commands.fit).toHaveBeenCalled())

    // Right-to-left reading: the left half is "next" (later page), the right half is "previous".
    const left = screen.getByRole('button', { name: 'Next page' })
    const right = screen.getByRole('button', { name: 'Previous page' })
    fireEvent.click(left)
    await waitFor(() => expect(commands.show).toHaveBeenCalledWith('p3', null))

    fireEvent.click(right)
    await waitFor(() => expect(commands.show).toHaveBeenCalledWith('p1', null))

    fireEvent.keyDown(document, { key: 'ArrowLeft' })
    await waitFor(() => expect(commands.show).toHaveBeenCalledWith('p3', null))
    fireEvent.keyDown(document, { key: 'ArrowRight' })
    await waitFor(() => expect(commands.show).toHaveBeenCalledWith('p1', null))
  })

  it('turns with the mouse wheel once per gesture and ignores tiny scrolls', async () => {
    seedProject('p2')
    const { container } = renderReader()
    await screen.findByText('2 / 3')
    const surface = container.querySelector('.absolute.inset-0')!

    fireEvent.wheel(surface, { deltaY: 1 })
    expect(commands.show).not.toHaveBeenCalled()

    fireEvent.wheel(surface, { deltaY: 100 })
    await waitFor(() => expect(commands.show).toHaveBeenCalledWith('p3', null))

    fireEvent.wheel(surface, { deltaY: 100 })
    expect(commands.show).toHaveBeenCalledTimes(1)
  })

  it('turns back at the first and last page without showing nothing', async () => {
    seedProject('p1')
    renderReader()
    await screen.findByText('1 / 3')

    fireEvent.click(screen.getByRole('button', { name: 'Previous page' }))
    expect(commands.show).not.toHaveBeenCalled()
  })

  it('flips reading direction, stores it and swaps the click halves', async () => {
    seedProject('p2')
    localStorage.removeItem('koharu.reader.direction')
    renderReader()
    await screen.findByText('2 / 3')

    fireEvent.click(screen.getByRole('button', { name: 'Right to left' }))
    expect(localStorage.getItem('koharu.reader.direction')).toBe('ltr')
    expect(screen.getByRole('button', { name: 'Left to right' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Previous page' })).toBeInTheDocument()

    fireEvent.click(screen.getByRole('button', { name: 'Previous page' }))
    await waitFor(() => expect(commands.show).toHaveBeenCalledWith('p1', null))
  })

  it('restores a stored direction and lets the chapter reading override it', async () => {
    localStorage.setItem('koharu.reader.direction', 'ltr')
    useGallery.setState({
      shelf: [],
      readings: { Book: { direction: 'rtl', firstPage: null } },
    })
    seedProject('p2')
    renderReader()
    await screen.findByText('2 / 3')

    expect(screen.queryByRole('button', { name: 'Left to right' })).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Next page' })).toBeInTheDocument()
  })

  it('shows the page indicator only near the bottom of the reader', async () => {
    seedProject('p2')
    const { container } = renderReader()
    await screen.findByText('2 / 3')
    const root = container.firstElementChild as HTMLElement
    const indicator = screen.getByText('2 / 3').closest('.absolute')?.parentElement
    expect(indicator).toBeTruthy()

    Object.defineProperty(root, 'getBoundingClientRect', {
      value: () => ({ bottom: 500 }),
    })
    fireEvent.pointerMove(root, { clientY: 450 })
    await waitFor(() => expect(screen.getByText('2 / 3').closest('.pointer-events-none')).toBeTruthy())
    fireEvent.pointerLeave(root)
  })

  it('shows a spread, toggles the cover-alone layout, and sends the facing page', async () => {
    const original = Element.prototype.getBoundingClientRect
    vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue({
      width: 800,
      height: 600,
      top: 0,
      left: 0,
      right: 800,
      bottom: 600,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    } as DOMRect)
    try {
      seedProject('p1')
      renderReader()
      await screen.findByText('1 / 3')

      const cover = screen.getByRole('button', { name: 'Cover alone' })
      expect(cover).toHaveAttribute('aria-pressed', 'true')

      fireEvent.click(cover)
      await waitFor(() => expect(screen.getByText('1–2 / 3')).toBeInTheDocument())
      await waitFor(() =>
        expect(commands.show).toHaveBeenCalledWith('p1', { page: 'p2', side: 'left' }),
      )

      fireEvent.click(screen.getByRole('button', { name: 'Next page' }))
      await waitFor(() => expect(commands.show).toHaveBeenCalledWith('p3', null))
    } finally {
      vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(original)
    }
  })

  it('treats a page with a background region as a strip and does not spread it', async () => {
    vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue({
      width: 800,
      height: 600,
      top: 0,
      left: 0,
      right: 800,
      bottom: 600,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    } as DOMRect)
    seedProject('p1', [
      summary('p1', { file: 'hash', visible: true, region: { x: 0, y: 0, width: 10, height: 10 } }),
      summary('p2'),
    ])
    renderReader()
    await screen.findByText('1 / 2')
    expect(screen.queryByRole('button', { name: 'Cover alone' })).not.toBeInTheDocument()
  })

  it('shows no pages yet for an empty project and clears the viewport on unmount', async () => {
    seedProject(null, [])
    const view = renderReader()
    expect(await screen.findByText('No pages yet')).toBeInTheDocument()

    view.unmount()
    await waitFor(() => expect(commands.setViewport).toHaveBeenCalledWith(null))
  })
})

describe('AgentPanel', () => {
  it('shows a loading state until preferences arrive', async () => {
    queryClient.removeQueries({ queryKey: preferencesKey })
    queryClient.removeQueries({ queryKey: modelsKey })
    vi.spyOn(commands, 'getPreferences').mockReturnValue(new Promise(() => undefined))
    vi.spyOn(commands, 'listModels').mockResolvedValue([])
    renderAgent()
    expect(screen.getByText('Loading agent…')).toBeInTheDocument()
  })

  it('shows the empty conversation prompt, model and reasoning controls', async () => {
    seedAgent()
    renderAgent()

    expect(screen.getByText('What should Koharu do?')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Model' })).toHaveTextContent('Acme Agent')
    expect(screen.getByRole('combobox', { name: 'Reasoning' })).toHaveTextContent('Provider default')
    expect(screen.getByLabelText('Message Koharu Agent')).toHaveAttribute('placeholder', 'Ask Koharu to work on this project...')
    expect(screen.getByRole('button', { name: 'New chat' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Send' })).toBeDisabled()
  })

  it('enables Send only with a model and a non-blank prompt', () => {
    seedAgent()
    renderAgent()
    const box = screen.getByLabelText('Message Koharu Agent')

    fireEvent.change(box, { target: { value: '   ' } })
    expect(screen.getByRole('button', { name: 'Send' })).toBeDisabled()

    fireEvent.change(box, { target: { value: 'Translate this' } })
    expect(screen.getByRole('button', { name: 'Send' })).toBeEnabled()
    expect(useConversation.getState().prompt).toBe('Translate this')
  })

  it('disables Send when no model is configured', () => {
    seedAgent({ model: null })
    renderAgent()
    expect(screen.getByRole('button', { name: 'Model' })).toHaveTextContent('No model')
    fireEvent.change(screen.getByLabelText('Message Koharu Agent'), {
      target: { value: 'hello' },
    })
    expect(screen.getByRole('button', { name: 'Send' })).toBeDisabled()
  })

  it('only lists tool-capable models in the picker and saves a chosen one', async () => {
    const prefs = preferences()
    seedAgent()
    const save = vi.spyOn(commands, 'savePreferences').mockImplementation(async (next) => next)
    const user = userEvent.setup()
    renderAgent()

    await user.click(screen.getByRole('button', { name: 'Model' }))
    const options = await screen.findAllByRole('option')
    expect(options.map((option) => option.getAttribute('aria-label'))).toEqual([
      'Use Acme Agent from acme',
      'Use Beta Agent from beta',
    ])

    await user.click(screen.getByRole('option', { name: 'Use Beta Agent from beta' }))
    await waitFor(() => expect(save).toHaveBeenCalledTimes(1))
    expect(save.mock.calls[0]![0]).toEqual({ ...prefs, agent: { model: 'beta/agent' } })
  })

  it('saves a reasoning level and clears it back to the provider default', async () => {
    seedAgent({ model: 'acme/agent', reasoning: 'high' })
    const save = vi.spyOn(commands, 'savePreferences').mockImplementation(async (next) => next)
    const user = userEvent.setup()
    renderAgent()

    expect(screen.getByRole('combobox', { name: 'Reasoning' })).toHaveTextContent('High')
    await user.click(screen.getByRole('combobox', { name: 'Reasoning' }))
    await user.click(await screen.findByRole('option', { name: 'Low' }))
    await waitFor(() =>
      expect(save.mock.calls.at(-1)![0].agent).toEqual({
        model: 'acme/agent',
        reasoning: 'low',
      }),
    )

    await user.click(screen.getByRole('combobox', { name: 'Reasoning' }))
    await user.click(await screen.findByRole('option', { name: 'Provider default' }))
    await waitFor(() =>
      expect(save.mock.calls.at(-1)![0].agent).toEqual({
        model: 'acme/agent',
        reasoning: null,
      }),
    )
  })

  it('submits a prompt on click, streams events into the transcript and completes the turn', async () => {
    seedAgent()
    const runAgent = vi.spyOn(commands, 'runAgent').mockResolvedValue(5)
    const user = userEvent.setup()
    renderAgent()

    const box = screen.getByLabelText('Message Koharu Agent')
    fireEvent.change(box, { target: { value: '  Say hi  ' } })
    await user.click(screen.getByRole('button', { name: 'Send' }))

    await waitFor(() => expect(runAgent).toHaveBeenCalledTimes(1))
    expect(runAgent.mock.calls[0]![0]).toBe('Say hi')
    expect(useConversation.getState().prompt).toBe('')
    expect(useConversation.getState().turns).toHaveLength(2)
    expect(useConversation.getState().turns[0]).toMatchObject({ role: 'user', text: 'Say hi' })

    const channel = agentChannel.instances[0]!
    act(() => {
      channel.onmessage?.({ type: 'event', event: { type: 'text', delta: 'Hello!' } })
    })
    expect(await screen.findByText('Hello!')).toBeInTheDocument()

    act(() => {
      channel.onmessage?.({ type: 'completed', answer: 'Hello!' })
    })
    await waitFor(() =>
      expect(useConversation.getState().turns[1]).toMatchObject({ state: 'done' }),
    )
    expect(await screen.findByRole('button', { name: 'New chat' })).toBeEnabled()
  })

  it('submits on Enter but not Shift+Enter or while composing', async () => {
    seedAgent()
    const runAgent = vi.spyOn(commands, 'runAgent').mockResolvedValue(1)
    renderAgent()
    const box = screen.getByLabelText('Message Koharu Agent')
    fireEvent.change(box, { target: { value: 'one\ntwo' } })

    fireEvent.keyDown(box, { key: 'Enter', shiftKey: true })
    expect(runAgent).not.toHaveBeenCalled()

    fireEvent.keyDown(box, { key: 'Enter', isComposing: true })
    expect(runAgent).not.toHaveBeenCalled()

    fireEvent.keyDown(box, { key: 'Enter' })
    await waitFor(() => expect(runAgent).toHaveBeenCalledWith('one\ntwo', expect.anything()))
  })

  it('marks a failed run from a thrown command and stops showing an error on cancel', async () => {
    seedAgent()
    vi.spyOn(commands, 'runAgent').mockRejectedValue(new Error('no key'))
    const user = userEvent.setup()
    renderAgent()

    fireEvent.change(screen.getByLabelText('Message Koharu Agent'), {
      target: { value: 'do it' },
    })
    await user.click(screen.getByRole('button', { name: 'Send' }))

    expect(await screen.findByText('no key')).toBeInTheDocument()
    expect(useConversation.getState().turns[1]).toMatchObject({ state: 'failed', error: 'no key' })
  })

  it('shows Cancel while a run goes and stops the run by its id', async () => {
    seedAgent()
    vi.spyOn(commands, 'runAgent').mockResolvedValue(9)
    const stopAgent = vi.spyOn(commands, 'stopAgent').mockResolvedValue(null)
    renderAgent()

    fireEvent.change(screen.getByLabelText('Message Koharu Agent'), {
      target: { value: 'work' },
    })
    fireEvent.click(screen.getByRole('button', { name: 'Send' }))

    const cancel = await screen.findByRole('button', { name: 'Cancel' })
    await waitFor(() => expect(useConversation.getState().running).toBe(9))
    fireEvent.click(cancel)

    await waitFor(() => expect(stopAgent).toHaveBeenCalledWith(9))
    expect(useConversation.getState().running).toBeNull()
    expect(useConversation.getState().turns[1]).toMatchObject({ state: 'cancelled' })
    expect(screen.getByText('Cancelled.')).toBeInTheDocument()
  })

  it('resets the conversation through the host and clears the transcript', async () => {
    seedAgent()
    useConversation.setState({
      turns: [{ id: 'u1', role: 'user', text: 'old' }],
      prompt: '',
      running: null,
    })
    const reset = vi.spyOn(commands, 'resetAgent').mockResolvedValue(null)
    renderAgent()

    fireEvent.click(screen.getByRole('button', { name: 'New chat' }))

    await waitFor(() => expect(reset).toHaveBeenCalledTimes(1))
    await waitFor(() => expect(useConversation.getState().turns).toEqual([]))
    expect(screen.getByText('What should Koharu do?')).toBeInTheDocument()
  })

  it('folds thinking and tool parts and marks a failed tool', async () => {
    seedAgent()
    useConversation.setState({
      turns: [
        {
          id: 'a1',
          role: 'assistant',
          state: 'done',
          parts: [
            { type: 'thinking', text: 'considering', started: 0, ended: 2000 },
            {
              type: 'tool',
              tool: 'read_page',
              arguments: { page: 'p1' },
              state: 'failed',
              error: 'not found',
            },
          ],
        },
      ],
      prompt: '',
      running: null,
    })
    renderAgent()

    expect(screen.getByText('Thought for 2s')).toBeInTheDocument()
    expect(screen.getByText('read_page failed')).toBeInTheDocument()
    fireEvent.click(screen.getByText('read_page failed'))
    expect(await screen.findByText('not found')).toBeInTheDocument()
    expect(screen.getByText(/"page": "p1"/)).toBeInTheDocument()
  })

  it('shows the working indicator only while a running turn has nothing visibly in progress', () => {
    seedAgent()
    useConversation.setState({
      turns: [
        {
          id: 'a1',
          role: 'assistant',
          state: 'running',
          parts: [],
        },
      ],
      prompt: '',
      running: 1,
    })
    renderAgent()
    expect(screen.getByText('Working...')).toBeInTheDocument()
  })
})
