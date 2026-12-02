import { useEffect, useState, type FormEvent } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useParams } from '@tanstack/react-router';
import { Check, Folder, Search } from 'lucide-react';
import { toast } from 'sonner';
import { queryKeys } from '@/lib/queryKeys';
import { cn } from '@/lib/utils';
import { api, type RepoInspection } from '@/services/api';

export function ProjectSettingsPage() {
  const { projectId } = useParams({ strict: false }) as { projectId: string };
  const queryClient = useQueryClient();

  const projectQuery = useQuery({
    queryKey: queryKeys.projects.detail(projectId),
    queryFn: () => api.getProject(projectId),
  });

  const project = projectQuery.data;
  const [defaultBranch, setDefaultBranch] = useState('');
  const [rootDir, setRootDir] = useState('');
  const [inspection, setInspection] = useState<RepoInspection | null>(null);

  useEffect(() => {
    if (project) {
      setDefaultBranch(project.default_branch);
      setRootDir(project.root_dir ?? '');
    }
  }, [project]);

  const inspectMutation = useMutation({
    mutationFn: api.inspectRepo,
    onSuccess: (data) => {
      setInspection(data);
      toast.success('Repository re-inspected.');
    },
    onError: (err: { response?: { data?: { error?: string } } }) => {
      toast.error(err.response?.data?.error ?? 'Failed to inspect repository.');
    },
  });

  const updateMutation = useMutation({
    mutationFn: (payload: { default_branch?: string; root_dir?: string | null }) =>
      api.updateProject(projectId, payload),
    onSuccess: (updated) => {
      queryClient.setQueryData(queryKeys.projects.detail(projectId), updated);
      queryClient.invalidateQueries({ queryKey: queryKeys.projects.list() });
      toast.success('Project settings saved.');
    },
    onError: (err: { response?: { data?: { error?: string } } }) => {
      toast.error(err.response?.data?.error ?? 'Failed to save settings.');
    },
  });

  if (!project) return null;

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    updateMutation.mutate({
      default_branch: defaultBranch.trim() || project.default_branch,
      root_dir: rootDir.trim() ? rootDir.trim() : null,
    });
  };

  return (
    <form
      onSubmit={handleSubmit}
      className="max-w-2xl rounded-lg border border-border bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.05)] space-y-5"
    >
      <div>
        <h2 className="text-base font-semibold text-foreground">Project Configuration</h2>
        <p className="mt-1 text-xs text-muted">
          Update the deployment branch or monorepo root directory (`PATCH /projects/&#123;id&#125;`).
        </p>
      </div>

      <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
        <div className="space-y-1.5">
          <label className="block text-xs font-medium text-muted">Project Name (read-only)</label>
          <input
            type="text"
            disabled
            value={project.name}
            className="w-full rounded-md border border-border bg-canvas/70 px-3 py-2 text-sm text-muted"
          />
        </div>
        <div className="space-y-1.5">
          <label className="block text-xs font-medium text-muted">Repository (read-only)</label>
          <input
            type="text"
            disabled
            value={project.repo_url}
            className="w-full rounded-md border border-border bg-canvas/70 px-3 py-2 text-sm font-mono text-muted"
          />
        </div>
      </div>

      <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
        <div className="space-y-1.5">
          <label htmlFor="settings-branch" className="block text-sm font-medium text-foreground">
            Default Branch
          </label>
          <input
            id="settings-branch"
            type="text"
            value={defaultBranch}
            onChange={(e) => setDefaultBranch(e.target.value)}
            className="w-full rounded-md border border-border bg-canvas px-3 py-2 text-sm font-mono text-foreground focus:outline-none focus:border-foreground"
          />
        </div>

        <div className="space-y-1.5">
          <label htmlFor="settings-root-dir" className="block text-sm font-medium text-foreground">
            Root Directory
          </label>
          <div className="flex gap-2">
            <input
              id="settings-root-dir"
              type="text"
              placeholder="(repository root)"
              value={rootDir}
              onChange={(e) => setRootDir(e.target.value)}
              className="flex-1 rounded-md border border-border bg-canvas px-3 py-2 text-sm font-mono text-foreground placeholder:text-muted focus:outline-none focus:border-foreground"
            />
            <button
              type="button"
              disabled={inspectMutation.isPending}
              onClick={() =>
                inspectMutation.mutate({
                  repo_url: project.repo_url,
                  branch: defaultBranch.trim() || undefined,
                })
              }
              className="inline-flex items-center gap-1 rounded-md border border-border bg-panel px-3 py-2 text-xs font-medium text-foreground hover:border-foreground/40 cursor-pointer"
            >
              <Search className="h-3.5 w-3.5" />
              <span>{inspectMutation.isPending ? '...' : 'Inspect'}</span>
            </button>
          </div>
        </div>
      </div>

      {inspection && (
        <div className="rounded-md border border-border bg-canvas p-3 space-y-1.5">
          <button
            type="button"
            onClick={() => setRootDir('')}
            className={cn(
              'w-full flex items-center justify-between rounded border px-2.5 py-1.5 text-xs cursor-pointer',
              rootDir === '' ? 'border-foreground bg-panel' : 'border-border bg-panel/60 text-muted',
            )}
          >
            <span className="inline-flex items-center gap-1.5 font-mono">
              <Folder className="h-3.5 w-3.5" />/ (root)
            </span>
            {rootDir === '' && <Check className="h-3.5 w-3.5 text-accent" />}
          </button>
          {inspection.directories.map((dir) => (
            <button
              key={dir.path}
              type="button"
              onClick={() => setRootDir(dir.path)}
              className={cn(
                'w-full flex items-center justify-between rounded border px-2.5 py-1.5 text-xs cursor-pointer',
                rootDir === dir.path
                  ? 'border-foreground bg-panel'
                  : 'border-border bg-panel/60 text-muted',
              )}
            >
              <span className="inline-flex items-center gap-1.5 font-mono">
                <Folder className="h-3.5 w-3.5" />/{dir.path}
              </span>
              {rootDir === dir.path && <Check className="h-3.5 w-3.5 text-accent" />}
            </button>
          ))}
        </div>
      )}

      <div className="pt-4 border-t border-border flex justify-end">
        <button
          type="submit"
          disabled={updateMutation.isPending}
          className="rounded-md bg-accent px-4 py-2 text-sm font-medium text-white hover:bg-accent-hover disabled:opacity-50 cursor-pointer"
        >
          {updateMutation.isPending ? 'Saving...' : 'Save Changes'}
        </button>
      </div>
    </form>
  );
}
