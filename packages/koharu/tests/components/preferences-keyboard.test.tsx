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
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { KeyboardPreferences } from '@/components/preferences/KeyboardPreferences'
import { queryClient } from '@/lib/queries'
import { useKoharuStore } from '@/lib/store'
import { commands } from '@koharu/ipc/protocol'

async function renderKeyboard() {
  vi.spyOn(commands, 'getKeyboard').mockResolvedValue({})
  const user = userEvent.setup()
  testingRender(
    <QueryClientProvider client={queryClient}>
      <KeyboardPreferences />
    </QueryClientProvider>,
  )
  await waitFor(() => expect(commands.getKeyboard).toHaveBeenCalled())
  return user
}

function shortcutButton(name: string) {
  const row = screen.getByText(name).closest('div.grid') as HTMLElement
  return within(row).getByRole('button')
}

beforeEach(() => {
  useKoharuStore.setState({ shortcuts: {} })
})

describe('keyboard preferences', () => {
  it('records the next key pressed and assigns it to the shortcut', async () => {
    const user = await renderKeyboard()
    const undo = shortcutButton('Undo')
    const original = undo.textContent

    await user.click(undo)
    expect(undo).toHaveAttribute('aria-pressed', 'true')
    expect(undo).toHaveTextContent('Press a key…')

    fireEvent.keyDown(undo, { key: 'k', code: 'KeyK', ctrlKey: true })

    await waitFor(() => expect(useKoharuStore.getState().shortcuts).toEqual({ undo: 'mod+k' }))
    expect(undo).toHaveAttribute('aria-pressed', 'false')
    expect(undo.textContent).not.toBe(original)
    expect(undo).not.toHaveTextContent('Press a key…')
  })

  it('cancels recording on Escape and on Tab blur', async () => {
    const user = await renderKeyboard()
    const undo = shortcutButton('Undo')
    const original = undo.textContent

    await user.click(undo)
    expect(undo).toHaveTextContent('Press a key…')
    fireEvent.keyDown(undo, { key: 'Escape', code: 'Escape' })
    expect(undo).toHaveTextContent(original ?? '')
    expect(useKoharuStore.getState().shortcuts).toEqual({})

    await user.click(undo)
    expect(undo).toHaveTextContent('Press a key…')
    await user.tab()
    expect(undo).toHaveTextContent(original ?? '')
    expect(useKoharuStore.getState().shortcuts).toEqual({})
  })

  it('asks before moving a key held by another shortcut', async () => {
    const user = await renderKeyboard()
    const undo = shortcutButton('Undo')
    await user.click(undo)
    fireEvent.keyDown(undo, { key: 'k', code: 'KeyK', ctrlKey: true })
    await waitFor(() => expect(useKoharuStore.getState().shortcuts).toEqual({ undo: 'mod+k' }))
    const label = undo.textContent?.trim() ?? ''

    const redo = shortcutButton('Redo')
    await user.click(redo)
    fireEvent.keyDown(redo, { key: 'k', code: 'KeyK', ctrlKey: true })

    const dialog = await screen.findByRole('alertdialog')
    expect(within(dialog).getByText(`Move ${label} to Redo?`)).toBeInTheDocument()
    expect(
      within(dialog).getByText(`${label} belongs to Undo now, which will be left without a key.`),
    ).toBeInTheDocument()

    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    await waitFor(() => expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument())
    expect(useKoharuStore.getState().shortcuts).toEqual({ undo: 'mod+k' })

    await user.click(redo)
    fireEvent.keyDown(redo, { key: 'k', code: 'KeyK', ctrlKey: true })
    const confirmation = await screen.findByRole('alertdialog')
    await user.click(within(confirmation).getByRole('button', { name: 'Move' }))

    await waitFor(() =>
      expect(useKoharuStore.getState().shortcuts).toEqual({ undo: null, redo: 'mod+k' }),
    )
    expect(shortcutButton('Undo')).toHaveTextContent('None')
    expect(shortcutButton('Redo').textContent?.trim()).toBe(label)
  })

  it('filters commands by name or recorded key and clears the search', async () => {
    const user = await renderKeyboard()
    const search = screen.getByLabelText('Search commands')

    await user.type(search, 'zoom')
    expect(screen.getByText('Zoom In')).toBeInTheDocument()
    expect(screen.getByText('Zoom Out')).toBeInTheDocument()
    expect(screen.queryByText('Undo')).not.toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'View' })).toBeInTheDocument()
    expect(screen.queryByRole('heading', { name: 'Edit' })).not.toBeInTheDocument()

    await user.clear(search)
    await user.type(search, 'ctrl+z')
    expect(screen.getByText('Undo')).toBeInTheDocument()
    expect(screen.queryByText('Zoom In')).not.toBeInTheDocument()

    await user.clear(search)
    await user.type(search, 'nothing matches this')
    expect(screen.getByText('No command matches.')).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Clear search' }))
    expect(search).toHaveValue('')
    expect(screen.getByText('Undo')).toBeInTheDocument()
  })

  it('resets all custom shortcuts and is disabled with no custom keys', async () => {
    const user = await renderKeyboard()
    const reset = screen.getByRole('button', { name: 'Reset all' })
    expect(reset).toBeDisabled()

    act(() => useKoharuStore.setState({ shortcuts: { undo: 'mod+k' } }))
    expect(reset).toBeEnabled()

    await user.click(reset)
    await waitFor(() => expect(reset).toBeDisabled())
    expect(useKoharuStore.getState().shortcuts).toEqual({})
  })
})
