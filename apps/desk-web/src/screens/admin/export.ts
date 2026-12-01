import { api } from '../../api/client';
import { toast } from '../../shell/toast';

/** Downloads the activity log as JSON (`GET /v1/activity/export`). */
export async function exportActivity(): Promise<void> {
  try {
    const data = await api.exportActivity({});
    const url = URL.createObjectURL(new Blob([JSON.stringify(data, null, 2)], { type: 'application/json' }));
    const a = document.createElement('a');
    a.href = url;
    a.download = 'ennead-activity.json';
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 1500);
  } catch (error) {
    toast((error as Error).message);
  }
}
