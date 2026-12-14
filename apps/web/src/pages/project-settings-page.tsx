import { useEffect, useState, type FormEvent } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useNavigate, useParams } from '@tanstack/react-router';
import { Check, ExternalLink, Folder, Search, Trash2 } from 'lucide-react';
import { toast } from 'sonner';
import { openGitHubAppPopup } from '@/lib/github-popup';
import { queryKeys } from '@/lib/queryKeys';
import { cn } from '@/lib/utils';
import { api, GITHUB_APP_INSTALL_URL, type RepoInspection } from '@/services/api';

export function ProjectSettingsPage() {
  const { projectId } = useParams({ strict: false }) as { projectId: string };
  const navigate = useNavigate();
  const queryClient = useQueryClient();

  const projectQuery = useQuery({
    queryKey: queryKeys.projects.detail(projectId),
    queryFn: () => api.getProject(projectId),
  });

  const project = projectQuery.data;
  const [name, setName] = useState('');
  const [nameError, setNameError] = useState<string | null>(null);
  const [defaultBranch, setDefaultBranch] = useState('');
  const [rootDir, setRootDir] = useState('');
  const [inspection, setInspection] = useState<RepoInspection | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);

  const projectIdVal = project?.id;
  const projectNameVal = project?.name;
  const projectBranchVal = project?.default_branch;
  const projectRootDirVal = project?.root_dir ?? '';

  useEffect(() => {
    if (projectIdVal) {
      setName(projectNameVal ?? '');
      setNameError(null);
      setDefaultBranch(projectBranchVal ?? '');
      setRootDir(projectRootDirVal);
    }
  }, [projectIdVal, projectNameVal, projectBranchVal, projectRootDirVal]);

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
    mutationFn: (payload: { name?: string; default_branch?: string; root_dir?: string | null }) =>
      api.updateProject(projectId, payload),
    onSuccess: (updated) => {
      setNameError(null);
      queryClient.setQueryData(queryKeys.projects.detail(projectId), updated);
      queryClient.invalidateQueries({ queryKey: queryKeys.projects.list() });
      toast.success('Project settings saved.');
    },
    onError: (err: { response?: { status?: number; data?: { error?: string } } }) => {
      const msg = err.response?.data?.error ?? 'Failed to save settings.';
      if (err.response?.status === 409) {
        setNameError(msg);
      }
      toast.error(msg);
    },
  });

  const deleteMutation = useMutation({
    mutationFn: () => api.deleteProject(projectId),
    onSuccess: () => {
      queryClient.removeQueries({ queryKey: queryKeys.projects.detail(projectId) });
      queryClient.invalidateQueries({ queryKey: queryKeys.projects.list() });
      toast.success('Project deleted.');
      navigate({ to: '/dashboard', replace: true });
    },
    onError: (err: { response?: { data?: { error?: string } } }) => {
      toast.error(err.response?.data?.error ?? 'Failed to delete project.');
    },
  });

  if (!project) return null;

  const trimmedName = name.trim();
  const previewUrl = api.appUrl(trimmedName || project.name);

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    if (!trimmedName) {
      setNameError('Project name cannot be empty.');
      return;
    }
    updateMutation.mutate({
      name: trimmedName !== project.name ? trimmedName : undefined,
      default_branch: defaultBranch.trim() || project.default_branch,
      root_dir: rootDir.trim() ? rootDir.trim() : null,
    });
  };

  return (
    <div className="max-w-2xl space-y-6">
      <form
        onSubmit={handleSubmit}
        className="rounded-lg border border-border bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.05)] space-y-5"
      >
        <div>
          <h2 className="text-base font-semibold text-foreground">Project Configuration</h2>
          <p className="mt-1 text-xs text-muted">
            Rename your project (updates your live URL) or change the branch and monorepo root directory.
          </p>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
          <div className="space-y-1.5">
            <label htmlFor="settings-name" className="block text-sm font-medium text-foreground">
              Project Name
            </label>
            <input
              id="settings-name"
              type="text"
              value={name}
              onChange={(e) => {
                setName(e.target.value);
                if (nameError) setNameError(null);
              }}
              className={cn(
                'w-full rounded-md border bg-canvas px-3 py-2 text-sm text-foreground focus:outline-none',
                nameError
                  ? 'border-status-failed focus:border-status-failed'
                  : 'border-border focus:border-foreground',
              )}
            />
            {nameError ? (
              <p className="text-xs text-status-failed">{nameError}</p>
            ) : (
              <p className="text-[11px] font-mono text-muted truncate" title={previewUrl}>
                Live URL: {previewUrl}
              </p>
            )}
          </div>
          <div className="space-y-1.5">
            <label className="block text-sm font-medium text-muted">Repository (read-only)</label>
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
              <span className="inline-flex items-center gap-2">
                <span className="text-muted">
                  {dir.manifests.length > 0
                    ? dir.manifests.join(', ')
                    : dir.runtime ?? (dir.deployable ? 'Deployable' : 'No manifest')}
                </span>
                {rootDir === dir.path && <Check className="h-3.5 w-3.5 text-accent" />}
              </span>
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

      <div className="rounded-lg border border-border bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.05)] flex flex-col sm:flex-row sm:items-center justify-between gap-4">
        <div>
          <div className="flex items-center gap-2">
            <h3 className="text-sm font-semibold text-foreground">Auto-Deploy on Push</h3>
            <span
              className={cn(
                'inline-flex items-center rounded-full px-2 py-0.5 text-[11px] font-medium',
                project.github_installation_id != null
                  ? 'bg-status-healthy/15 text-status-healthy'
                  : 'bg-canvas text-muted border border-border',
              )}
            >
              {project.github_installation_id != null ? 'GitHub App Connected' : 'Not Connected'}
            </span>
          </div>
          <p className="mt-1 text-xs text-muted">
            {project.github_installation_id != null ? (
              <>
                Pushes to <span className="font-mono text-foreground">{project.default_branch}</span>{' '}
                automatically trigger a build and deployment.
              </>
            ) : (
              <>
                Install the Shipyard GitHub App on this repository so pushes to{' '}
                <span className="font-mono text-foreground">{project.default_branch}</span>{' '}
                automatically redeploy without clicking Trigger Deploy.
              </>
            )}
          </p>
        </div>
        {GITHUB_APP_INSTALL_URL && (
          <button
            type="button"
            onClick={() =>
              openGitHubAppPopup(
                project.github_installation_id != null
                  ? `https://github.com/settings/installations/${project.github_installation_id}`
                  : GITHUB_APP_INSTALL_URL,
                () => {
                  queryClient.invalidateQueries({ queryKey: queryKeys.github.installation() });
                  queryClient.invalidateQueries({ queryKey: queryKeys.projects.detail(projectId) });
                },
              )
            }
            className="inline-flex items-center gap-1.5 shrink-0 rounded-md border border-border bg-canvas px-3 py-1.5 text-xs font-medium text-foreground hover:border-foreground/40 cursor-pointer"
          >
            <span>
              {project.github_installation_id != null
                ? 'Manage GitHub App'
                : 'Install GitHub App'}
            </span>
            <ExternalLink className="h-3.5 w-3.5" />
          </button>
        )}
      </div>

      <div className="rounded-lg border border-status-failed/30 bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.05)] flex flex-col sm:flex-row sm:items-center justify-between gap-4">
        <div>
          <h3 className="text-sm font-semibold text-foreground">Danger Zone</h3>
          <p className="mt-1 text-xs text-muted">
            Permanently delete <span className="font-mono text-foreground">{project.name}</span> and its
            build, deployment, and environment history.
          </p>
        </div>
        <div className="flex items-center gap-2 shrink-0">
          {confirmDelete ? (
            <>
              <button
                type="button"
                onClick={() => setConfirmDelete(false)}
                className="rounded-md border border-border px-3 py-1.5 text-xs font-medium text-muted hover:text-foreground cursor-pointer"
              >
                Cancel
              </button>
              <button
                type="button"
                disabled={deleteMutation.isPending}
                onClick={() => deleteMutation.mutate()}
                className="inline-flex items-center gap-1.5 rounded-md bg-status-failed px-3 py-1.5 text-xs font-medium text-white hover:opacity-90 disabled:opacity-50 cursor-pointer"
              >
                <Trash2 className="h-3.5 w-3.5" />
                <span>{deleteMutation.isPending ? 'Deleting...' : 'Confirm Delete'}</span>
              </button>
            </>
          ) : (
            <button
              type="button"
              onClick={() => setConfirmDelete(true)}
              className="inline-flex items-center gap-1.5 rounded-md border border-status-failed/40 bg-panel px-3 py-1.5 text-xs font-medium text-status-failed hover:bg-status-failed/5 cursor-pointer"
            >
              <Trash2 className="h-3.5 w-3.5" />
              <span>Delete Project</span>
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
