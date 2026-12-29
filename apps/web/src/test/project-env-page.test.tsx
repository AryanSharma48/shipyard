import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { parseDotEnv } from '@/lib/env-parser';
import { ProjectEnvPage } from '@/pages/project-env-page';
import { api } from '@/services/api';

vi.mock('@tanstack/react-router', () => ({
  useParams: () => ({ projectId: 'proj-1' }),
}));

function renderEnvPage() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={queryClient}>
      <ProjectEnvPage />
    </QueryClientProvider>,
  );
}

describe('ProjectEnvPage (redaction-safe env editor)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('keeps saved values masked and only submits explicitly replaced keys', async () => {
    const user = userEvent.setup();

    vi.spyOn(api, 'listEnvVars').mockResolvedValue({
      project_id: 'proj-1',
      environment: 'production',
      variables: [
        { key: 'DATABASE_URL', value: '********', updated_at: new Date().toISOString() },
        { key: 'PORT', value: '********', updated_at: new Date().toISOString() },
      ],
    });
    const upsertSpy = vi.spyOn(api, 'upsertEnvVars').mockResolvedValue({
      project_id: 'proj-1',
      environment: 'production',
      variables: [],
    });

    renderEnvPage();

    expect(await screen.findByText('DATABASE_URL')).toBeInTheDocument();
    expect(screen.getByText('PORT')).toBeInTheDocument();
    // 1 masked reference in the info banner + 2 masked variable rows
    expect(screen.getAllByText('********').length).toBeGreaterThanOrEqual(2);

    // Click Replace on the first row (DATABASE_URL)
    const replaceButtons = screen.getAllByRole('button', { name: /replace/i });
    await user.click(replaceButtons[0]);

    const replaceInput = screen.getByPlaceholderText(/enter new value to replace/i);
    await user.type(replaceInput, 'postgres://new-host/db');

    await user.click(screen.getByRole('button', { name: /save changes/i }));

    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledWith('proj-1', {
        environment: 'production',
        variables: { DATABASE_URL: 'postgres://new-host/db' },
      });
    });
  });

  it('blocks saving invalid POSIX environment variable keys', async () => {
    const user = userEvent.setup();

    vi.spyOn(api, 'listEnvVars').mockResolvedValue({
      project_id: 'proj-1',
      environment: 'production',
      variables: [],
    });
    const upsertSpy = vi.spyOn(api, 'upsertEnvVars');

    renderEnvPage();

    await screen.findByText(/no variables configured/i);
    await user.click(screen.getByRole('button', { name: /add variable/i }));

    await user.type(screen.getByLabelText('Variable key'), '123_INVALID');
    await user.type(screen.getByLabelText('Variable value'), 'secret');
    await user.click(screen.getByRole('button', { name: /save changes/i }));

    expect(screen.getByText(/must match \[A-Za-z_\]\[A-Za-z0-9_\]\*/i)).toBeInTheDocument();
    expect(upsertSpy).not.toHaveBeenCalled();
  });

  it('splits pasted multi-line .env content into separate draft rows and preserves value casing', async () => {
    const user = userEvent.setup();

    vi.spyOn(api, 'listEnvVars').mockResolvedValue({
      project_id: 'proj-1',
      environment: 'production',
      variables: [],
    });
    const upsertSpy = vi.spyOn(api, 'upsertEnvVars').mockResolvedValue({
      project_id: 'proj-1',
      environment: 'production',
      variables: [],
    });

    renderEnvPage();

    await screen.findByText(/no variables configured/i);
    await user.click(screen.getByRole('button', { name: /add variable/i }));

    const keyInput = screen.getByLabelText('Variable key');
    fireEvent.paste(keyInput, {
      clipboardData: {
        getData: () => 'API_URL=https://example.com?a=1&b=2\r\nSECRET_KEY="MyMixedCaseSecret"\n',
      },
    });

    const keyInputs = screen.getAllByLabelText('Variable key');
    const valueInputs = screen.getAllByLabelText('Variable value');
    expect(keyInputs).toHaveLength(2);
    expect(keyInputs[0]).toHaveValue('API_URL');
    expect(valueInputs[0]).toHaveValue('https://example.com?a=1&b=2');
    expect(keyInputs[1]).toHaveValue('SECRET_KEY');
    expect(valueInputs[1]).toHaveValue('MyMixedCaseSecret');

    await user.click(screen.getByRole('button', { name: /save changes \(2\)/i }));
    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledWith('proj-1', {
        environment: 'production',
        variables: {
          API_URL: 'https://example.com?a=1&b=2',
          SECRET_KEY: 'MyMixedCaseSecret',
        },
      });
    });
  });

  it('stages matching saved keys as replacements when pasting and does not hijack value pastes', async () => {
    const user = userEvent.setup();

    vi.spyOn(api, 'listEnvVars').mockResolvedValue({
      project_id: 'proj-1',
      environment: 'production',
      variables: [
        { key: 'DATABASE_URL', value: '********', updated_at: new Date().toISOString() },
      ],
    });
    const upsertSpy = vi.spyOn(api, 'upsertEnvVars').mockResolvedValue({
      project_id: 'proj-1',
      environment: 'production',
      variables: [],
    });

    renderEnvPage();

    await screen.findByText('DATABASE_URL');
    await user.click(screen.getByRole('button', { name: /add variable/i }));

    fireEvent.paste(screen.getByLabelText('Variable key'), {
      clipboardData: {
        getData: () => 'DATABASE_URL=postgres://updated/db\nNEW_KEY=initial',
      },
    });

    // Existing key is staged in the masked replacement input, not duplicated as a draft row.
    const replaceInput = screen.getByPlaceholderText(/enter new value to replace/i);
    expect(replaceInput).toHaveAttribute('type', 'password');
    expect(replaceInput).toHaveValue('postgres://updated/db');

    expect(screen.getAllByLabelText('Variable key')).toHaveLength(1);
    expect(screen.getByLabelText('Variable key')).toHaveValue('NEW_KEY');

    // Pasting a string with `=` into the value field should not split into another row.
    const valueInput = screen.getByLabelText('Variable value');
    fireEvent.paste(valueInput, {
      clipboardData: {
        getData: () => 'FOO=bar',
      },
    });
    expect(screen.getAllByLabelText('Variable key')).toHaveLength(1);

    await user.click(screen.getByRole('button', { name: /save changes \(2\)/i }));
    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledWith('proj-1', {
        environment: 'production',
        variables: {
          DATABASE_URL: 'postgres://updated/db',
          NEW_KEY: 'initial',
        },
      });
    });
  });

  it('imports variables from an uploaded .env file', async () => {
    vi.spyOn(api, 'listEnvVars').mockResolvedValue({
      project_id: 'proj-1',
      environment: 'production',
      variables: [],
    });

    renderEnvPage();

    await screen.findByText(/no variables configured/i);

    const fileInput = screen.getByLabelText('Import .env file') as HTMLInputElement;
    const file = new File(
      ['# App config\nexport PORT=8080\nJWT_SECRET=\'s3cr3t=val\'\n'],
      '.env.local',
      { type: 'text/plain' },
    );
    // jsdom File may lack .text() depending on version; ensure it resolves cleanly.
    if (typeof file.text !== 'function') {
      Object.defineProperty(file, 'text', {
        value: async () => '# App config\nexport PORT=8080\nJWT_SECRET=\'s3cr3t=val\'\n',
      });
    }

    fireEvent.change(fileInput, { target: { files: [file] } });

    await waitFor(() => {
      expect(screen.getAllByLabelText('Variable key')).toHaveLength(2);
    });
    expect(screen.getAllByLabelText('Variable key')[0]).toHaveValue('PORT');
    expect(screen.getAllByLabelText('Variable value')[0]).toHaveValue('8080');
    expect(screen.getAllByLabelText('Variable key')[1]).toHaveValue('JWT_SECRET');
    expect(screen.getAllByLabelText('Variable value')[1]).toHaveValue('s3cr3t=val');
  });

  it('separates Frontend vs Backend tabs on Full-Stack projects, inserts ${SHIPYARD_APP_URL}, and rebuilds Frontend only', async () => {
    const user = userEvent.setup();

    vi.spyOn(api, 'getProject').mockResolvedValue({
      id: 'proj-1',
      name: 'online-buzzer',
      repo_url: 'https://github.com/acme/online-buzzer',
      default_branch: 'main',
      root_dir: null,
      project_mode: 'fullstack',
      frontend_root_dir: 'frontend',
      backend_root_dir: 'backend',
      owner_username: 'acme',
      created_at: '2026-01-01T00:00:00Z',
      updated_at: '2026-01-01T00:00:00Z',
    });
    const listSpy = vi.spyOn(api, 'listEnvVars').mockResolvedValue({
      project_id: 'proj-1',
      environment: 'production',
      target: 'frontend',
      variables: [],
    });
    const upsertSpy = vi.spyOn(api, 'upsertEnvVars').mockResolvedValue({
      project_id: 'proj-1',
      environment: 'production',
      target: 'frontend',
      variables: [],
    });
    const buildSpy = vi.spyOn(api, 'triggerProjectBuild').mockResolvedValue({
      id: 'b-fe-2',
      project_id: 'proj-1',
      commit_sha: 'a237a2b',
      branch: 'main',
      status: 'queued',
      build_target: 'frontend',
      image_digest: null,
      created_at: '2026-01-01T00:00:00Z',
      started_at: null,
      finished_at: null,
      failure_reason: null,
    });

    renderEnvPage();

    expect(await screen.findByRole('tab', { name: /Frontend \(Static Build\)/i })).toHaveAttribute(
      'aria-selected',
      'true',
    );
    expect(screen.getByRole('tab', { name: /Backend \(Container Runtime\)/i })).toBeInTheDocument();

    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith('proj-1', 'production', 'frontend');
    });

    await user.click(screen.getByRole('button', { name: /\+ Add App URL \(WebSocket\)/i }));
    const keyInput = screen.getByLabelText('Variable key');
    const valInput = screen.getByLabelText('Variable value');
    expect(valInput).toHaveValue('${SHIPYARD_APP_URL}');

    await user.type(keyInput, 'VITE_BACKEND_URL');
    await user.click(screen.getByRole('button', { name: /Save Changes \(1\)/i }));

    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledWith('proj-1', {
        environment: 'production',
        target: 'frontend',
        variables: { VITE_BACKEND_URL: '${SHIPYARD_APP_URL}' },
      });
    });

    const rebuildBtn = await screen.findByRole('button', { name: /Rebuild Frontend/i });
    await user.click(rebuildBtn);

    await waitFor(() => {
      expect(buildSpy).toHaveBeenCalledWith('proj-1', { target: 'frontend' });
    });
  });
});

describe('parseDotEnv', () => {
  it('handles comments, export, quotes, multiline values, duplicates, and skipped lines', () => {
    const raw = [
      '\uFEFF# full line comment',
      '',
      'export HOST=localhost # inline comment',
      'HASH_IN_VAL=abc#123',
      'EMPTY=',
      'URL=https://example.com?x=1&y=2',
      'SINGLE=\'no\\nescape\'',
      'DOUBLE="line1\\nline2\\t\\"ok\\"\\\\"',
      'MULTILINE="first',
      'second"',
      'DUP=one',
      'DUP=two',
      'not a valid line',
      '123_BAD=nope',
    ].join('\r\n');

    const result = parseDotEnv(raw);
    expect(result.skipped).toBe(2);
    expect(result.entries).toEqual([
      { key: 'HOST', value: 'localhost' },
      { key: 'HASH_IN_VAL', value: 'abc#123' },
      { key: 'EMPTY', value: '' },
      { key: 'URL', value: 'https://example.com?x=1&y=2' },
      { key: 'SINGLE', value: 'no\\nescape' },
      { key: 'DOUBLE', value: 'line1\nline2\t"ok"\\' },
      { key: 'MULTILINE', value: 'first\nsecond' },
      { key: 'DUP', value: 'two' },
    ]);
  });
});
