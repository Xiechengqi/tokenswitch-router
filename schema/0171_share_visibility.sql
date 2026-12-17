-- NULL preserves legacy discovery. A listing or free access overrides the preference.
ALTER TABLE shares ADD COLUMN personal_only INTEGER CHECK(personal_only IN (0,1));
