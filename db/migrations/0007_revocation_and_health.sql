-- Additive (Wave 2 integration).
-- A model profile revision can be revoked: a run pinned to it may no longer reserve model spend.
ALTER TABLE desk.model_profile_version DROP CONSTRAINT model_profile_version_status_check;
ALTER TABLE desk.model_profile_version ADD CONSTRAINT model_profile_version_status_check
    CHECK (status IN ('draft','published','superseded','revoked'));
-- Health verifies the applied schema version instead of reporting the embedded one.
GRANT SELECT ON public._sqlx_migrations TO desk_api;
