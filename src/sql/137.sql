ALTER TABLE servers ADD COLUMN selected_inbound_ids TEXT
        CHECK(selected_inbound_ids IS NULL OR
              (json_valid(selected_inbound_ids) AND json_type(selected_inbound_ids) = 'array'));
