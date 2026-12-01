/** Prototype `studio`: the role list and the profile form of the selected role. */
import { setUi, useUi } from '../room/uiState';
import { AGlyph, Card, Head, LinkTo, Pill } from '../ui/primitives';
import { useRouting } from './agents/data';
import { fieldsOf, signature } from './agents/rules';
import { ProfileForm } from './agents/StudioForm';
import { waiting } from './common';

export default function Studio() {
  const r = useRouting();
  const { agent } = useUi();
  const { profiles, providers } = r;
  const profile = profiles ? (profiles.find((p) => p.index === agent) ?? profiles[0]) : undefined;
  const typeOf = (id: string) => providers?.find((v) => v.id === id)?.type ?? 'Unassigned';
  return (
    <>
      <Head
        title={
          <>
            Agent <em>Studio</em>
          </>
        }
        sub="Fine-tune one agent at a time: instructions, tools, budgets and fallbacks. Test on fixture evidence, then publish."
        actions={
          <>
            <LinkTo label="Model routing" route="models" />
            <LinkTo label="Provider connections" route="providers" />
          </>
        }
      />
      {profiles && providers?.length && profile ? (
        <div className="grid2 studiogrid" style={{ gridTemplateColumns: 'minmax(220px,.7fr) minmax(0,1.9fr)' }}>
          <div>
            <Card title="Harness roles">
              <div className="pad" style={{ padding: 8 }}>
                {profiles.map((p) => (
                  <button
                    type="button"
                    className="rolepick"
                    data-do="editRole"
                    data-arg={String(p.index)}
                    aria-current={p.index === profile.index ? 'true' : undefined}
                    key={p.index}
                    onClick={() => setUi({ agent: p.index })}
                  >
                    <AGlyph role={p.index} />
                    <span>
                      <b style={{ fontSize: 14 }}>{p.name}</b>
                      <small>{typeOf(p.published.provider) + ' · v' + p.published.rev + (p.draft ? ' · draft' : '')}</small>
                    </span>
                  </button>
                ))}
              </div>
            </Card>
          </div>
          <div>
            <Card
              title={
                <span style={{ display: 'inline-flex', alignItems: 'center', gap: 10 }}>
                  <AGlyph role={profile.index} />
                  {profile.name}
                </span>
              }
              action={<Pill cl={profile.draft ? 'warn' : 'mint'}>{profile.draft ? 'Draft' : 'Published'}</Pill>}
            >
              {/* remount when the stored configuration changes, so the fields show it */}
              <ProfileForm
                key={profile.index + ':' + signature(fieldsOf(profile.draft ?? profile.published)) + ':' + (profile.draft_tested ? 't' : '')}
                profile={profile}
                providers={providers}
              />
            </Card>
          </div>
        </div>
      ) : (
        <section className="card pad">{profiles && providers ? <div className="empty">{profiles.length === 0 ? 'No agent profiles are set up in this book yet. Studio appears once profiles are seeded.' : 'No provider connections.'}</div> : waiting(r.failed)}</section>
      )}
    </>
  );
}
