import { QueryClientProvider } from '@tanstack/react-query'
import { act, render as testingRender, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'

import { GalleryPreferences } from '@/components/preferences/GalleryPreferences'
import { queryClient } from '@/lib/queries'
import { commands, type Account, type Site } from '@koharu/ipc/protocol'

const sites: Site[] = [
  { id: 'manga', name: 'Manga Site', catalogs: ['popular'], signIn: true },
  { id: 'notes', name: 'Notes Site', catalogs: [], signIn: false },
]

function seedLibraryCaches(site: string) {
  queryClient.setQueryData(['site', site], { cached: true })
  queryClient.setQueryData(['site-all', 'site', site], { cached: true })
}

function expectLibraryCachesPurged(site: string) {
  expect(queryClient.getQueryData(['site', site])).toBeUndefined()
  expect(queryClient.getQueryData(['site-all', 'site', site])).toBeUndefined()
}

describe('gallery preferences', () => {
  it('lists accounts, shows no-account-needed sites, and signs out with a cache purge', async () => {
    let account: Account | null = { name: 'Alice' }
    vi.spyOn(commands, 'listSites').mockResolvedValue(sites)
    vi.spyOn(commands, 'getAccount').mockImplementation(async () => account)
    vi.spyOn(commands, 'signOutSite').mockImplementation(async () => {
      account = null
      return null
    })
    const signInSite = vi.spyOn(commands, 'signInSite').mockResolvedValue(null)
    const user = userEvent.setup()
    testingRender(
      <QueryClientProvider client={queryClient}>
        <GalleryPreferences />
      </QueryClientProvider>,
    )

    expect(await screen.findByText('Signed in as Alice')).toBeInTheDocument()
    expect(screen.getByText('Manga Site')).toBeInTheDocument()
    expect(screen.getByText('Notes Site')).toBeInTheDocument()
    expect(screen.getByText('No account needed')).toBeInTheDocument()
    expect(commands.getAccount).toHaveBeenCalledWith('manga')
    expect(commands.getAccount).not.toHaveBeenCalledWith('notes')

    seedLibraryCaches('manga')
    await user.click(screen.getByRole('button', { name: 'Sign out of Manga Site' }))

    await waitFor(() => expect(commands.signOutSite).toHaveBeenCalledWith('manga'))
    expect(await screen.findByRole('button', { name: 'Sign in' })).toBeInTheDocument()
    expect(screen.queryByText('Signed in as Alice')).not.toBeInTheDocument()
    expectLibraryCachesPurged('manga')
    expect(signInSite).not.toHaveBeenCalled()
  })

  it('signs in, stays busy while waiting, and purges cached library pages', async () => {
    let account: Account | null = null
    let finishSignIn: (() => void) | undefined
    vi.spyOn(commands, 'listSites').mockResolvedValue(sites)
    vi.spyOn(commands, 'getAccount').mockImplementation(async () => account)
    const signInSite = vi.spyOn(commands, 'signInSite').mockImplementation(
      () =>
        new Promise<null>((resolve) => {
          finishSignIn = () => {
            account = { name: 'Bob' }
            resolve(null)
          }
        }),
    )
    vi.spyOn(commands, 'signOutSite').mockResolvedValue(null)
    const user = userEvent.setup()
    testingRender(
      <QueryClientProvider client={queryClient}>
        <GalleryPreferences />
      </QueryClientProvider>,
    )

    const signIn = await screen.findByRole('button', { name: 'Sign in' })
    seedLibraryCaches('manga')
    await user.click(signIn)

    await waitFor(() => expect(signInSite).toHaveBeenCalledWith('manga'))
    expect(signIn).toBeDisabled()
    expect(signIn).toHaveAttribute('aria-busy', 'true')

    act(() => finishSignIn?.())

    expect(await screen.findByText('Signed in as Bob')).toBeInTheDocument()
    expect(
      await screen.findByRole('button', { name: 'Sign out of Manga Site' }),
    ).toBeInTheDocument()
    expectLibraryCachesPurged('manga')
  })
})
