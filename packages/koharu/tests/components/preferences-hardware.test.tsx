import { QueryClientProvider } from '@tanstack/react-query'
import { render as testingRender, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'

import { HardwarePreferences } from '@/components/preferences/HardwarePreferences'
import { queryClient } from '@/lib/queries'
import { commands, type Gpu } from '@koharu/ipc/protocol'

const openUrl = vi.hoisted(() => vi.fn(async () => undefined))
vi.mock('@tauri-apps/plugin-opener', () => ({ openUrl }))

function renderHardware(gpus: Gpu[]) {
  vi.spyOn(commands, 'getHardware').mockResolvedValue(gpus)
  const user = userEvent.setup()
  testingRender(
    <QueryClientProvider client={queryClient}>
      <HardwarePreferences />
    </QueryClientProvider>,
  )
  return user
}

const runningGpu: Gpu = {
  device: {
    name: 'CUDA0',
    index: 0,
    description: 'NVIDIA GeForce RTX 5090',
    backend: { kind: 'cuda', compute_capability: 120 },
    integrated: false,
  },
  status: { kind: 'running', memory: { free: 8 * 2 ** 30, total: 24 * 2 ** 30 } },
}

const usableGpu: Gpu = {
  device: {
    name: 'CUDA1',
    index: 1,
    description: 'Quiet GPU',
    backend: { kind: 'cuda', compute_capability: 120 },
    integrated: false,
  },
  status: { kind: 'usable' },
}

const failedGpu: Gpu = {
  device: {
    name: 'CPU',
    index: 0,
    description: 'Processor',
    backend: { kind: 'cpu' },
    integrated: true,
  },
  status: { kind: 'failed', error: 'no cuda' },
}

const oldArchitectureGpu: Gpu = {
  device: {
    name: 'CUDA2',
    index: 2,
    description: 'Old GPU',
    backend: { kind: 'cuda', compute_capability: 61 },
    integrated: false,
  },
  status: {
    kind: 'unusable',
    reason: { kind: 'architecture', compute_capability: 61, required: 75 },
  },
}

const oldDriverGpu: Gpu = {
  device: {
    name: 'ROCM0',
    index: 0,
    description: 'Radeon',
    backend: { kind: 'rocm', target: 'gfx1100' },
    integrated: false,
  },
  status: { kind: 'unusable', reason: { kind: 'driver', version: 12000, required: 13010 } },
}

describe('hardware preferences', () => {
  it('lists running, failed, and unusable GPUs with memory and problem details', async () => {
    renderHardware([runningGpu, usableGpu, failedGpu, oldArchitectureGpu])

    expect(await screen.findByText('NVIDIA GeForce RTX 5090')).toBeInTheDocument()
    expect(screen.getByText('Selected automatically for local models')).toBeInTheDocument()
    expect(screen.getByText('8 GB free of 24 GB')).toBeInTheDocument()
    expect(screen.getAllByText('CUDA').length).toBeGreaterThan(0)
    expect(screen.getByText("Koharu couldn't start on it: no cuda")).toBeInTheDocument()
    expect(
      screen.getByText('Its CUDA compute capability is 6.1, and Koharu needs 7.5 or newer.'),
    ).toBeInTheDocument()
    expect(screen.queryByText('Quiet GPU')).not.toBeInTheDocument()
    expect(
      screen.queryByText('Koharu found no graphics processor it can run models on.'),
    ).not.toBeInTheDocument()
  })

  it('reports when no GPU can run models', async () => {
    renderHardware([])

    expect(
      await screen.findByText('Koharu found no graphics processor it can run models on.'),
    ).toBeInTheDocument()
  })

  it('hides usable-but-unused GPUs and reports no usable GPU', async () => {
    renderHardware([usableGpu])

    expect(
      await screen.findByText('Koharu found no graphics processor it can run models on.'),
    ).toBeInTheDocument()
    expect(screen.queryByText('Quiet GPU')).not.toBeInTheDocument()
  })

  it('explains a driver problem and opens the NVIDIA driver page', async () => {
    const user = renderHardware([oldDriverGpu])

    expect(
      await screen.findByText(
        'Its driver supports CUDA 12.0, and Koharu needs CUDA 13.1 or newer. Update the NVIDIA driver.',
      ),
    ).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Get NVIDIA drivers' }))
    await waitFor(() => expect(openUrl).toHaveBeenCalledWith('https://www.nvidia.com/drivers'))
  })

  it('shows a loading state while the GPU list is being read', () => {
    vi.spyOn(commands, 'getHardware').mockReturnValue(new Promise(() => {}))
    testingRender(
      <QueryClientProvider client={queryClient}>
        <HardwarePreferences />
      </QueryClientProvider>,
    )

    expect(screen.getByText('Getting the graphics processor ready…')).toBeInTheDocument()
  })
})
