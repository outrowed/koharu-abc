import { QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen } from '@testing-library/react'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'

import { PipelinePreferences } from '@/components/preferences/PipelinePreferences'
import { queryClient } from '@/lib/queries'
import type { PipelineConfig } from '@koharu/ipc/protocol'

vi.mock('@/components/controls/ModelPicker', () => ({
  ModelPicker: () => null,
}))

const initial: PipelineConfig = {
  detector: { model: 'koharu-layout-highres', onomatopoeia: true, style: false },
  recognizer: { model: 'manga-ocr-ar' },
  inpainter: { model: 'lama', fill: 'flux3-klein', prompt: 'Clean it' },
  translator: {},
}

function Harness({ onChange }: { onChange: (value: PipelineConfig) => void }) {
  const [value, setValue] = useState(initial)
  return (
    <PipelinePreferences
      models={[]}
      value={value}
      onChange={(next) => {
        setValue(next)
        onChange(next)
      }}
    />
  )
}

function renderHarness(onChange: (value: PipelineConfig) => void) {
  return render(
    <QueryClientProvider client={queryClient}>
      <Harness onChange={onChange} />
    </QueryClientProvider>,
  )
}

describe('PipelinePreferences per-stage execution', () => {
  it('shows no endpoint fields while every stage is local', () => {
    renderHarness(vi.fn())

    expect(screen.queryByLabelText('Base URL')).not.toBeInTheDocument()
    for (const toggle of screen.getAllByRole('switch', { name: 'Run remotely' })) {
      expect(toggle).not.toBeChecked()
    }
    expect(screen.getAllByRole('switch', { name: 'Run remotely' })).toHaveLength(3)
  })

  it('writes a remote endpoint for one stage and preserves the rest', () => {
    const onChange = vi.fn()
    renderHarness(onChange)

    fireEvent.click(screen.getAllByRole('switch', { name: 'Run remotely' })[0])
    expect(onChange).toHaveBeenLastCalledWith({
      ...initial,
      detector: { ...initial.detector, remote: { base_url: null, model: null } },
    })

    fireEvent.change(screen.getByLabelText('Base URL'), {
      target: { value: 'http://localhost:8000' },
    })
    fireEvent.change(screen.getByLabelText('Model override (optional)'), {
      target: { value: 'custom-detector' },
    })
    expect(onChange).toHaveBeenLastCalledWith({
      ...initial,
      detector: {
        ...initial.detector,
        remote: { base_url: 'http://localhost:8000', model: 'custom-detector' },
      },
    })

    fireEvent.click(screen.getByRole('switch', { name: 'Run remotely', checked: true }))
    expect(onChange).toHaveBeenLastCalledWith({
      ...initial,
      detector: { ...initial.detector, remote: null },
    })
    expect(screen.queryByLabelText('Base URL')).not.toBeInTheDocument()
  })
})
