-- B4 Model routing: catalog traits, routing presets, and discarding staged profile drafts.
-- The catalog and the presets are global reference data (no tenant column, so no RLS), read-only
-- for app roles like desk.strategy_version. A preset names (provider_type, model); the API resolves
-- it to the tenant's own enabled provider at request time, so no provider id is stored here.
-- Traits and costs are illustrative for the demo catalogue (mock MODEL_META / ROUTE_PRESETS).

CREATE TABLE IF NOT EXISTS desk.model_catalog (
    provider_type text NOT NULL CHECK (provider_type IN ('openai','anthropic','google','openrouter','ollama','groq','custom')),
    model text NOT NULL CHECK (length(model) BETWEEN 1 AND 120),
    tier text NOT NULL CHECK (tier IN ('Deep','Fast','Balanced','Local','Custom')),
    depth smallint NOT NULL CHECK (depth BETWEEN 1 AND 5),
    speed smallint NOT NULL CHECK (speed BETWEEN 1 AND 5),
    cost_per_call_usd numeric(12,4) CHECK (cost_per_call_usd IS NULL OR cost_per_call_usd >= 0),
    illustrative boolean NOT NULL DEFAULT true,
    sort_order int NOT NULL DEFAULT 0,
    PRIMARY KEY (provider_type, model)
);

CREATE TABLE IF NOT EXISTS desk.model_routing_preset (
    preset_key text PRIMARY KEY CHECK (preset_key ~ '^[a-z][a-z0-9_]{0,31}$'),
    label text NOT NULL CHECK (length(label) BETWEEN 1 AND 40),
    description text NOT NULL CHECK (length(description) BETWEEN 1 AND 200),
    illustrative boolean NOT NULL DEFAULT true,
    sort_order int NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS desk.model_routing_preset_assignment (
    preset_key text NOT NULL REFERENCES desk.model_routing_preset ON DELETE CASCADE,
    role text NOT NULL CHECK (role IN ('coordinator','news_analyst','technical_analyst','quant_researcher','strategy_selector','challenger','portfolio_planner','position_monitor','outcome_reviewer')),
    provider_type text NOT NULL CHECK (provider_type IN ('openai','anthropic','google','openrouter','ollama','groq','custom')),
    model text NOT NULL,
    PRIMARY KEY (preset_key, role)
);

INSERT INTO desk.model_catalog (provider_type, model, tier, depth, speed, cost_per_call_usd, sort_order) VALUES
    ('openai',     'openai-reasoning-demo', 'Deep',     5, 2, 0.14, 0),
    ('openai',     'openai-fast-demo',      'Fast',     2, 5, 0.02, 1),
    ('anthropic',  'claude-adaptive-demo',  'Deep',     5, 3, 0.13, 2),
    ('anthropic',  'claude-swift-demo',     'Fast',     3, 5, 0.03, 3),
    ('google',     'gemini-thinking-demo',  'Balanced', 4, 3, 0.07, 4),
    ('google',     'gemini-flash-demo',     'Fast',     2, 5, 0.01, 5),
    ('openrouter', 'router-model-demo',     'Balanced', 3, 3, 0.06, 6),
    ('ollama',     'local-research-demo',   'Local',    2, 3, 0.00, 7),
    ('groq',       'groq-reasoning-demo',   'Fast',     3, 5, 0.02, 8)
ON CONFLICT (provider_type, model) DO NOTHING;

INSERT INTO desk.model_routing_preset (preset_key, label, description, sort_order) VALUES
    ('balanced', 'Balanced',      'The default mix: deep models where judgement matters, quick ones for checks.', 0),
    ('frugal',   'Frugal',        'Fast, low-cost models everywhere. Good for wide scans and replays.', 1),
    ('deep',     'Deep thinkers', 'Maximum reasoning on analysis, challenge and planning. Slower and costlier.', 2)
ON CONFLICT (preset_key) DO NOTHING;

INSERT INTO desk.model_routing_preset_assignment (preset_key, role, provider_type, model) VALUES
    ('balanced', 'coordinator',       'openai',     'openai-reasoning-demo'),
    ('balanced', 'news_analyst',      'anthropic',  'claude-adaptive-demo'),
    ('balanced', 'technical_analyst', 'ollama',     'local-research-demo'),
    ('balanced', 'quant_researcher',  'google',     'gemini-thinking-demo'),
    ('balanced', 'strategy_selector', 'openai',     'openai-reasoning-demo'),
    ('balanced', 'challenger',        'openrouter', 'router-model-demo'),
    ('balanced', 'portfolio_planner', 'openai',     'openai-reasoning-demo'),
    ('balanced', 'position_monitor',  'ollama',     'local-research-demo'),
    ('balanced', 'outcome_reviewer',  'groq',       'groq-reasoning-demo'),
    ('frugal',   'coordinator',       'openai',     'openai-fast-demo'),
    ('frugal',   'news_analyst',      'google',     'gemini-flash-demo'),
    ('frugal',   'technical_analyst', 'groq',       'groq-reasoning-demo'),
    ('frugal',   'quant_researcher',  'google',     'gemini-flash-demo'),
    ('frugal',   'strategy_selector', 'openai',     'openai-fast-demo'),
    ('frugal',   'challenger',        'anthropic',  'claude-swift-demo'),
    ('frugal',   'portfolio_planner', 'openai',     'openai-fast-demo'),
    ('frugal',   'position_monitor',  'groq',       'groq-reasoning-demo'),
    ('frugal',   'outcome_reviewer',  'google',     'gemini-flash-demo'),
    ('deep',     'coordinator',       'openai',     'openai-reasoning-demo'),
    ('deep',     'news_analyst',      'anthropic',  'claude-adaptive-demo'),
    ('deep',     'technical_analyst', 'google',     'gemini-thinking-demo'),
    ('deep',     'quant_researcher',  'openai',     'openai-reasoning-demo'),
    ('deep',     'strategy_selector', 'anthropic',  'claude-adaptive-demo'),
    ('deep',     'challenger',        'anthropic',  'claude-adaptive-demo'),
    ('deep',     'portfolio_planner', 'openai',     'openai-reasoning-demo'),
    ('deep',     'position_monitor',  'google',     'gemini-thinking-demo'),
    ('deep',     'outcome_reviewer',  'anthropic',  'claude-swift-demo')
ON CONFLICT (preset_key, role) DO NOTHING;

-- Reference data: SELECT only for the app roles; the research role gets nothing.
REVOKE ALL ON desk.model_catalog, desk.model_routing_preset, desk.model_routing_preset_assignment
    FROM desk_api, desk_worker, desk_research;
GRANT SELECT ON desk.model_catalog, desk.model_routing_preset, desk.model_routing_preset_assignment
    TO desk_api, desk_worker;

-- "Discard staged" and "a staged value equal to the published one" remove the draft row. Drafts are
-- mutable working copies (upserted in place), not audit rows. desk_api may delete drafts only:
-- the restrictive policy keeps published, superseded and revoked revisions immutable, on top of
-- the permissive tenant_scope policy from 0006.
GRANT DELETE ON desk.model_profile_version TO desk_api;
DROP POLICY IF EXISTS draft_delete_only ON desk.model_profile_version;
CREATE POLICY draft_delete_only ON desk.model_profile_version
    AS RESTRICTIVE FOR DELETE TO desk_api
    USING (status = 'draft');
