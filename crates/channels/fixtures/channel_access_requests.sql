-- Fixture for channel access request tests.
--
-- Users: owner and member participate in the team channel; outsider and
-- latecomer are on the same team but not in the channel. stranger is on
-- another team. loner is on no team. Only outsider has a profile name.
-- Channels: ...10 team channel of team ...a1, ...11 public, ...12 direct
-- message, ...13 private (owner and member participate; its team is the
-- owner's), ...14 private owned by loner (no team).
INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES
('00000000-0000-0000-0000-000000000001', 'owner@join.test', 'owner@join.test', 'join_owner'),
('00000000-0000-0000-0000-000000000002', 'member@join.test', 'member@join.test', 'join_member'),
('00000000-0000-0000-0000-000000000003', 'outsider@join.test', 'outsider@join.test', 'join_outsider'),
('00000000-0000-0000-0000-000000000004', 'latecomer@join.test', 'latecomer@join.test', 'join_latecomer'),
('00000000-0000-0000-0000-000000000005', 'stranger@join.test', 'stranger@join.test', 'join_stranger'),
('00000000-0000-0000-0000-000000000006', 'loner@join.test', 'loner@join.test', 'join_loner');
INSERT INTO "User" (id, email, macro_user_id) VALUES
('macro|owner@join.test', 'owner@join.test', '00000000-0000-0000-0000-000000000001'),
('macro|member@join.test', 'member@join.test', '00000000-0000-0000-0000-000000000002'),
('macro|outsider@join.test', 'outsider@join.test', '00000000-0000-0000-0000-000000000003'),
('macro|latecomer@join.test', 'latecomer@join.test', '00000000-0000-0000-0000-000000000004'),
('macro|stranger@join.test', 'stranger@join.test', '00000000-0000-0000-0000-000000000005'),
('macro|loner@join.test', 'loner@join.test', '00000000-0000-0000-0000-000000000006');
INSERT INTO team (id, name, owner_id) VALUES
('00000000-0000-0000-0000-0000000000a1', 'Join Team', 'macro|owner@join.test'),
('00000000-0000-0000-0000-0000000000a2', 'Other Team', 'macro|stranger@join.test');
INSERT INTO team_user (user_id, team_id, team_role) VALUES
('macro|owner@join.test', '00000000-0000-0000-0000-0000000000a1', 'owner'),
('macro|member@join.test', '00000000-0000-0000-0000-0000000000a1', 'member'),
('macro|outsider@join.test', '00000000-0000-0000-0000-0000000000a1', 'member'),
('macro|latecomer@join.test', '00000000-0000-0000-0000-0000000000a1', 'member'),
('macro|stranger@join.test', '00000000-0000-0000-0000-0000000000a2', 'owner');
INSERT INTO macro_user_info (macro_user_id, first_name, last_name) VALUES
('00000000-0000-0000-0000-000000000003', 'Olive', 'Outsider');
INSERT INTO comms_channels (id, name, owner_id, channel_type, team_id) VALUES
('00000000-0000-0000-0000-000000000010', 'design', 'macro|owner@join.test', 'team', '00000000-0000-0000-0000-0000000000a1'),
('00000000-0000-0000-0000-000000000011', 'general', 'macro|owner@join.test', 'public', NULL),
('00000000-0000-0000-0000-000000000012', NULL, 'macro|owner@join.test', 'direct_message', NULL),
('00000000-0000-0000-0000-000000000013', 'secret', 'macro|owner@join.test', 'private', NULL),
('00000000-0000-0000-0000-000000000014', 'solo', 'macro|loner@join.test', 'private', NULL);
INSERT INTO comms_channel_participants (channel_id, user_id, role) VALUES
('00000000-0000-0000-0000-000000000010', 'macro|owner@join.test', 'owner'),
('00000000-0000-0000-0000-000000000010', 'macro|member@join.test', 'member'),
('00000000-0000-0000-0000-000000000012', 'macro|owner@join.test', 'owner'),
('00000000-0000-0000-0000-000000000012', 'macro|member@join.test', 'member'),
('00000000-0000-0000-0000-000000000013', 'macro|owner@join.test', 'owner'),
('00000000-0000-0000-0000-000000000013', 'macro|member@join.test', 'member'),
('00000000-0000-0000-0000-000000000014', 'macro|loner@join.test', 'owner');
