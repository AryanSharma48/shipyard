import { useEffect, useRef, useState, type FormEvent } from 'react';
import { useMutation, useQueryClient } from '@tanstack/react-query';
import { Link, useNavigate } from '@tanstack/react-router';
import { ArrowLeft, Check, Folder, GitBranch, Search } from 'lucide-react';
import { toast } from 'sonner';
import { queryKeys } from '@/lib/queryKeys';
import { cn } from '@/lib/utils';
import { api, type RepoInspection } from '@/services/api';

function suggestNameFromRepoUrl(url: string): string {
  const cleaned = url.trim().replace(/\/+$/, '').replace(/\.git$/, '');
  const parts = cleaned.split('/');
  return parts[parts.length - 1] || '';
}

function initialRepoUrlFromSearch(): string {
  return new URLSearchParams(window.location.search).get('repo_url')?.trim() ?? '';
}

export function NewProjectPage() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();

  const initialRepoUrl = useRef(initialRepoUrlFromSearch());
  const autoInspected = useRef(false);

  const [repoUrl, setRepoUrl] = useState(() => initialRepoUrl.current);
  const [branch, setBranch] = useState('main');
  const [name, setName] = useState(() => suggestNameFromRepoUrl(initialRepoUrl.current));
  const [rootDir, setRootDir] = useState<string>('');
  const [inspection, setInspection] = useState<RepoInspection | null>(null);

  const inspectMutation = useMutation({
    mutationFn: api.inspectRepo,
    onSuccess: (data) => {
      setInspection(data);
      if (data.branch) setBranch(data.branch);
      if (!name.trim()) {
        setName(suggestNameFromRepoUrl(data.repo_url));
      }
      if (data.suggested_root_dir) {
        setRootDir(data.suggested_root_dir === '.' ? '' : data.suggested_root_dir);
      } else if (data.root_deployable) {
        setRootDir('');
      }
      toast.success('Repository inspected.');
    },
    onError: (err: { response?: { data?: { error?: string } } }) => {
      toast.error(err.response?.data?.error ?? 'Failed to inspect repository.');
    },
  });

  useEffect(() => {
    if (initialRepoUrl.current && !autoInspected.current) {
      autoInspected.current = true;
      inspectMutation.mutate({ repo_url: initialRepoUrl.current });
    }
  }, [inspectMutation]);

  const createMutation = useMutation({
    mutationFn: api.createProject,
    onSuccess: (project) => {
      queryClient.invalidateQueries({ queryKey: queryKeys.projects.list() });
      toast.success(`Project "${project.name}" created.`);
      navigate({ to: '/projects/$projectId', params: { projectId: project.id } });
    },
    onError: (err: { response?: { data?: { error?: string } } }) => {
      toast.error(err.response?.data?.error ?? 'Failed to create project.');
    },
  });

  const handleInspect = () => {
    const trimmed = repoUrl.trim();
    if (!trimmed) {
      toast.error('Enter a GitHub repository URL first.');
      return;
    }
    inspectMutation.mutate({
      repo_url: trimmed,
      branch: branch.trim() || undefined,
    });
  };

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    const trimmedName = name.trim();
    const trimmedRepo = repoUrl.trim();
    if (!trimmedName || !trimmedRepo) {
      toast.error('Project name and repository URL are required.');
      return;
    }
    createMutation.mutate({
      name: trimmedName,
      repo_url: trimmedRepo,
      default_branch: branch.trim() || 'main',
      root_dir: rootDir.trim() ? rootDir.trim() : null,
    });
  };

  return (
    <div className="max-w-2xl space-y-6">
      <div>
        <Link
          to="/dashboard"
          className="inline-flex items-center gap-1.5 text-xs text-muted hover:text-foreground mb-3"
        >
          <ArrowLeft className="h-3.5 w-3.5" />
          <span>Back to projects</span>
        </Link>
        <h1 className="font-sans font-bold text-2xl sm:text-3xl tracking-[-0.03em] text-foreground">
          New Project
        </h1>
        <p className="mt-1 text-sm text-muted leading-relaxed">
          Inspect a GitHub repository to auto-detect its runtime or monorepo subdirectory, then
          register it with Shipyard.
        </p>
      </div>

      <form
        onSubmit={handleSubmit}
        className="rounded-lg border border-border bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.05)] space-y-5"
      >
        {/* Repo URL + Inspect */}
        <div className="space-y-2">
          <label htmlFor="repo-url" className="block text-sm font-medium text-foreground">
            GitHub Repository URL
          </label>
          <div className="flex gap-2">
            <input
              id="repo-url"
              type="url"
              required
              placeholder="https://github.com/owner/repo"
              value={repoUrl}
              onChange={(e) => {
                setRepoUrl(e.target.value);
                if (!name.trim()) {
                  const guessed = suggestNameFromRepoUrl(e.target.value);
                  if (guessed) setName(guessed);
                }
              }}
              className="flex-1 rounded-md border border-border bg-canvas px-3 py-2 text-sm font-mono text-foreground placeholder:text-muted focus:outline-none focus:border-foreground"
            />
            <button
              type="button"
              onClick={handleInspect}
              disabled={inspectMutation.isPending}
              className="inline-flex items-center gap-1.5 rounded-md border border-border bg-panel px-3.5 py-2 text-sm font-medium text-foreground hover:border-foreground/40 disabled:opacity-50 cursor-pointer"
            >
              <Search className="h-4 w-4" />
              <span>{inspectMutation.isPending ? 'Inspecting...' : 'Inspect'}</span>
            </button>
          </div>
        </div>

        {/* Inspection Results */}
        {inspection && (
          <div className="rounded-md border border-border bg-canvas p-4 space-y-3">
            <div className="flex items-center justify-between text-xs">
              <span className="font-semibold text-foreground">Repository Inspection</span>
              <span className="font-mono text-muted">branch: {inspection.branch}</span>
            </div>

            <div className="space-y-1.5">
              <button
                type="button"
                onClick={() => setRootDir('')}
                className={cn(
                  'w-full flex items-center justify-between rounded-md border px-3 py-2 text-left text-xs cursor-pointer',
                  rootDir === ''
                    ? 'border-foreground bg-panel text-foreground'
                    : 'border-border bg-panel/60 text-muted hover:text-foreground',
                )}
              >
                <div className="flex items-center gap-2">
                  <Folder className="h-3.5 w-3.5" />
                  <span className="font-mono">/ (repository root)</span>
                </div>
                <div className="flex items-center gap-2">
                  <span className="text-muted">
                    {inspection.root_has_dockerfile
                      ? 'Dockerfile'
                      : inspection.root_deployable
                        ? inspection.root_lockfiles.join(', ') || 'Deployable'
                        : 'Not directly deployable'}
                  </span>
                  {rootDir === '' && <Check className="h-3.5 w-3.5 text-accent" />}
                </div>
              </button>

              {inspection.directories.map((dir) => (
                <button
                  key={dir.path}
                  type="button"
                  onClick={() => setRootDir(dir.path)}
                  className={cn(
                    'w-full flex items-center justify-between rounded-md border px-3 py-2 text-left text-xs cursor-pointer',
                    rootDir === dir.path
                      ? 'border-foreground bg-panel text-foreground'
                      : 'border-border bg-panel/60 text-muted hover:text-foreground',
                  )}
                >
                  <div className="flex items-center gap-2">
                    <Folder className="h-3.5 w-3.5" />
                    <span className="font-mono">/{dir.path}</span>
                  </div>
                  <div className="flex items-center gap-2">
                    <span className="text-muted">
                      {dir.manifests.length > 0
                        ? dir.manifests.join(', ')
                        : dir.runtime ?? (dir.deployable ? 'Deployable' : 'No manifest')}
                    </span>
                    {rootDir === dir.path && <Check className="h-3.5 w-3.5 text-accent" />}
                  </div>
                </button>
              ))}
            </div>
          </div>
        )}

        {/* Project Name */}
        <div className="space-y-2">
          <label htmlFor="project-name" className="block text-sm font-medium text-foreground">
            Project Name
          </label>
          <input
            id="project-name"
            type="text"
            required
            placeholder="orders-api"
            value={name}
            onChange={(e) => setName(e.target.value)}
            className="w-full rounded-md border border-border bg-canvas px-3 py-2 text-sm text-foreground placeholder:text-muted focus:outline-none focus:border-foreground"
          />
          <p className="text-xs text-muted">
            Used for the wake-on-request proxy URL:{' '}
            <code className="font-mono text-foreground">
              {api.appUrl(name.trim() || 'your-project')}
            </code>
          </p>
        </div>

        {/* Branch & Root Dir */}
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
          <div className="space-y-2">
            <label htmlFor="default-branch" className="block text-sm font-medium text-foreground">
              Default Branch
            </label>
            <div className="relative">
              <GitBranch className="h-4 w-4 text-muted absolute left-3 top-2.5" />
              <input
                id="default-branch"
                type="text"
                value={branch}
                onChange={(e) => setBranch(e.target.value)}
                className="w-full rounded-md border border-border bg-canvas pl-9 pr-3 py-2 text-sm font-mono text-foreground focus:outline-none focus:border-foreground"
              />
            </div>
          </div>

          <div className="space-y-2">
            <label htmlFor="root-dir" className="block text-sm font-medium text-foreground">
              Root Directory <span className="text-muted font-normal">(optional)</span>
            </label>
            <input
              id="root-dir"
              type="text"
              placeholder="apps/api"
              value={rootDir}
              onChange={(e) => setRootDir(e.target.value)}
              className="w-full rounded-md border border-border bg-canvas px-3 py-2 text-sm font-mono text-foreground placeholder:text-muted focus:outline-none focus:border-foreground"
            />
          </div>
        </div>

        <div className="pt-2 flex items-center justify-end gap-3 border-t border-border">
          <Link
            to="/dashboard"
            className="rounded-md border border-border bg-panel px-4 py-2 text-sm font-medium text-muted hover:text-foreground"
          >
            Cancel
          </Link>
          <button
            type="submit"
            disabled={createMutation.isPending}
            className="rounded-md bg-accent px-4 py-2 text-sm font-medium text-white hover:bg-accent-hover disabled:opacity-50 cursor-pointer"
          >
            {createMutation.isPending ? 'Creating...' : 'Create Project'}
          </button>
        </div>
      </form>
    </div>
  );
}
