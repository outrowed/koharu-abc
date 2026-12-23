import { QueryClientProvider } from '@tanstack/react-query'
import {
  act,
  fireEvent,
  render as testingRender,
  screen,
  waitFor,
  within,
} from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'

import { ProviderPreferences } from '@/components/preferences/ProviderPreferences'
import { queryClient } from '@/lib/queries'
import { commands, type Providers, type Vendor } from '@koharu/ipc/protocol'

const openUrl = vi.hoisted(() => vi.fn(async () => undefined))
vi.mock('@tauri-apps/plugin-opener', () => ({ openUrl }))

function renderProviders(vendors: Vendor[], value: Providers = {}, onChange = vi.fn()) {
  const user = userEvent.setup()
  vi.spyOn(commands, 'listVendors').mockResolvedValue(vendors)
  vi.spyOn(commands, 'setApiKey').mockResolvedValue(null)
  vi.spyOn(commands, 'signOut').mockResolvedValue(null)
  vi.spyOn(commands, 'stopSignIn').mockResolvedValue(null)
  testingRender(
    <QueryClientProvider client={queryClient}>
      <ProviderPreferences value={value} onChange={onChange} />
    </QueryClientProvider>,
  )
  return { user, onChange }
}

function rowFor(vendorName: string) {
  return screen
    .getByText(vendorName)
    .closest(
      'div.grid.grid-cols-\\[minmax\\(150px\\,0\\.9fr\\)_minmax\\(220px\\,1\\.1fr\\)\\]',
    ) as HTMLElement
}

describe('provider preferences', () => {
  it('stores a typed API key on blur and clears a stored credential', async () => {
    const { user } = renderProviders([
      { name: 'openai', connected: false },
      { name: 'anthropic', connected: true },
    ])

    const key = await screen.findByLabelText('OpenAI credential')
    expect(key).toHaveAttribute('placeholder', 'Not configured')
    await user.type(key, 'sk-secret')
    fireEvent.blur(key)
    await waitFor(() => expect(commands.setApiKey).toHaveBeenCalledWith('openai', 'sk-secret'))
    await waitFor(() => expect(key).toHaveValue(''))

    const clear = await screen.findByRole('button', { name: 'Clear Anthropic credential' })
    await user.click(clear)
    await waitFor(() => expect(commands.setApiKey).toHaveBeenCalledWith('anthropic', null))
  })

  it('commits a valid base URL on blur and ignores an invalid one', async () => {
    const { onChange } = renderProviders([{ name: 'ollama', connected: false }], {
      openai: { base_url: 'https://api.openai.com' },
    })

    const baseUrl = await screen.findByLabelText('Base URL')
    fireEvent.change(baseUrl, { target: { value: 'not a url' } })
    expect(baseUrl).toHaveAttribute('aria-invalid', 'true')
    fireEvent.blur(baseUrl)
    expect(onChange).not.toHaveBeenCalled()

    fireEvent.change(baseUrl, { target: { value: 'http://localhost:11434' } })
    expect(baseUrl).toHaveAttribute('aria-invalid', 'false')
    fireEvent.blur(baseUrl)
    await waitFor(() => expect(onChange).toHaveBeenCalledTimes(1))
    expect(onChange).toHaveBeenLastCalledWith({
      openai: { base_url: 'https://api.openai.com' },
      ollama: { base_url: 'http://localhost:11434' },
    })
  })

  it('removes a vendor endpoint when its base URL is cleared', async () => {
    const { onChange } = renderProviders([{ name: 'ollama', connected: false }], {
      openai: { base_url: 'https://api.openai.com' },
      ollama: { base_url: 'http://old:1234' },
    })

    const baseUrl = await screen.findByLabelText('Base URL')
    expect(baseUrl).toHaveValue('http://old:1234')
    fireEvent.change(baseUrl, { target: { value: '' } })
    fireEvent.blur(baseUrl)

    await waitFor(() => expect(onChange).toHaveBeenCalledTimes(1))
    expect(onChange).toHaveBeenLastCalledWith({ openai: { base_url: 'https://api.openai.com' } })
  })

  it('shows the context window only for vendors that take one and commits it', async () => {
    const { onChange } = renderProviders(
      [
        { name: 'ollama', connected: false },
        { name: 'openai-compatible', connected: false },
      ],
      { 'openai-compatible': { base_url: 'http://localhost:8080' } },
    )

    await screen.findByLabelText('Ollama credential')
    expect(screen.getAllByLabelText('Context length (tokens)')).toHaveLength(1)
    expect(within(rowFor('Ollama')).queryByLabelText('Context length (tokens)')).toBeNull()

    const contextWindow = within(rowFor('OpenAI-compatible')).getByLabelText(
      'Context length (tokens)',
    )
    fireEvent.change(contextWindow, { target: { value: '8192' } })
    fireEvent.blur(contextWindow)

    await waitFor(() => expect(onChange).toHaveBeenCalled())
    expect(onChange).toHaveBeenLastCalledWith({
      'openai-compatible': { base_url: 'http://localhost:8080', context_window: 8192 },
    })
  })

  it('removes a vendor endpoint when the context window is cleared', async () => {
    const { onChange } = renderProviders([{ name: 'openai-compatible', connected: false }], {
      'openai-compatible': { context_window: 8192 },
    })

    const contextWindow = await screen.findByLabelText('Context length (tokens)')
    expect(contextWindow).toHaveValue('8192')
    fireEvent.change(contextWindow, { target: { value: '' } })
    fireEvent.blur(contextWindow)

    await waitFor(() => expect(onChange).toHaveBeenCalled())
    expect(onChange).toHaveBeenLastCalledWith({})
  })

  it('shows pending sign-in, delivers the device code, and stops sign-in on cancel', async () => {
    let deliver: ((raw: { index: number; message: unknown }) => void) | undefined
    Object.defineProperty(window, '__TAURI_INTERNALS__', {
      configurable: true,
      writable: true,
      value: {
        transformCallback: (callback: (raw: { index: number; message: unknown }) => void) => {
          deliver = callback
          return 1
        },
        unregisterCallback: vi.fn(),
      },
    })
    let finish: (() => void) | undefined
    vi.spyOn(commands, 'signIn').mockImplementation(
      () =>
        new Promise<null>((resolve) => {
          finish = () => resolve(null)
        }),
    )

    const { user } = renderProviders([{ name: 'chatgpt', connected: false }])
    const signIn = await screen.findByRole('button', { name: 'Sign in to ChatGPT' })
    await user.click(signIn)

    await waitFor(() => expect(commands.signIn).toHaveBeenCalled())
    expect(await screen.findByText('Waiting for sign-in…')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeInTheDocument()

    act(() => {
      deliver?.({
        index: 0,
        message: { url: 'https://auth.example/signin', opened: false, code: 'ABCD-1234' },
      })
    })

    expect(await screen.findByText('ABCD-1234')).toBeInTheDocument()
    expect(screen.getByText('Enter this code on the page your browser opened.')).toBeInTheDocument()
    await waitFor(() => expect(openUrl).toHaveBeenCalledWith('https://auth.example/signin'))

    await user.click(screen.getByRole('button', { name: 'Open sign-in page' }))
    await waitFor(() => expect(openUrl).toHaveBeenCalledTimes(2))

    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    await waitFor(() => expect(commands.stopSignIn).toHaveBeenCalled())

    act(() => finish?.())
    expect(await screen.findByRole('button', { name: 'Sign in to ChatGPT' })).toBeInTheDocument()
    expect(screen.queryByText('Waiting for sign-in…')).not.toBeInTheDocument()
  })

  it('does not open the browser again when the sign-in prompt says it was opened', async () => {
    let deliver: ((raw: { index: number; message: unknown }) => void) | undefined
    Object.defineProperty(window, '__TAURI_INTERNALS__', {
      configurable: true,
      writable: true,
      value: {
        transformCallback: (callback: (raw: { index: number; message: unknown }) => void) => {
          deliver = callback
          return 1
        },
        unregisterCallback: vi.fn(),
      },
    })
    let finish: (() => void) | undefined
    vi.spyOn(commands, 'signIn').mockImplementation(
      () =>
        new Promise<null>((resolve) => {
          finish = () => resolve(null)
        }),
    )

    const { user } = renderProviders([{ name: 'grok', connected: false }])
    await user.click(await screen.findByRole('button', { name: 'Sign in to Grok' }))
    await waitFor(() => expect(commands.signIn).toHaveBeenCalled())

    act(() => {
      deliver?.({
        index: 0,
        message: { url: 'https://auth.example/signin', opened: true, code: null },
      })
    })

    expect(
      await screen.findByText('Finish signing in on the page your browser opened.'),
    ).toBeInTheDocument()
    expect(openUrl).not.toHaveBeenCalled()

    act(() => finish?.())
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Sign in to Grok' })).toBeInTheDocument(),
    )
  })

  it('signs out of a connected sign-in vendor', async () => {
    const { user } = renderProviders([{ name: 'chatgpt', connected: true }])

    const signOut = await screen.findByRole('button', { name: 'Sign out of ChatGPT' })
    await user.click(signOut)
    await waitFor(() => expect(commands.signOut).toHaveBeenCalledWith('chatgpt'))
  })
})
