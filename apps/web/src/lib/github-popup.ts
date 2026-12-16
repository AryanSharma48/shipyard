const GITHUB_APP_POPUP_EVENT = 'shipyard:github-app-updated';

export function openGitHubAppPopup(url: string | null, onDone?: () => void): void {
  if (!url) return;
  const width = 920;
  const height = 740;
  const left = Math.max(0, Math.round(window.screenX + (window.outerWidth - width) / 2));
  const top = Math.max(0, Math.round(window.screenY + (window.outerHeight - height) / 2));
  const features = `popup=yes,width=${width},height=${height},left=${left},top=${top},scrollbars=yes,resizable=yes`;

  const popup = window.open(url, 'shipyard-github-app', features);
  if (!popup) {
    window.open(url, '_blank', 'noopener,noreferrer');
    return;
  }

  popup.focus();

  let done = false;
  const finish = () => {
    if (done) return;
    done = true;
    window.clearInterval(pollId);
    window.removeEventListener('message', handleMessage);
    onDone?.();
  };

  const handleMessage = (event: MessageEvent) => {
    if (event.origin !== window.location.origin || event.source !== popup) return;
    if (event.data?.type === GITHUB_APP_POPUP_EVENT) {
      finish();
    }
  };

  window.addEventListener('message', handleMessage);
  const pollId = window.setInterval(() => {
    if (popup.closed) finish();
  }, 500);
}

/**
 * If GitHub redirected the popup back to our Setup URL (/projects/new?installation_id=...),
 * notify the parent window to refresh its repo list and close the popup automatically.
 */
export function notifyAndCloseIfGitHubPopup(): boolean {
  if (!window.opener || window.opener.closed) return false;
  const params = new URLSearchParams(window.location.search);
  if (!params.has('installation_id') && !params.has('setup_action')) return false;

  try {
    window.opener.postMessage({ type: GITHUB_APP_POPUP_EVENT }, window.location.origin);
  } catch {
    // Parent window will still refresh when popup.closed triggers.
  }
  window.close();
  return true;
}
