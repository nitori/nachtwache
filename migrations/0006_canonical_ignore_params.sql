-- Query parameters that are left out when a link is compared with the
-- canonical URL of its target: tracking and campaign parameters, which don't
-- make a link wrong. The links themselves are still followed as written.
--
-- Existing sites get the same list a new site starts with
-- (`DEFAULT_CANONICAL_IGNORE_PARAMS` in src/site.rs).
ALTER TABLE sites ADD COLUMN canonical_ignore_params TEXT NOT NULL DEFAULT '[]';

UPDATE sites SET canonical_ignore_params = '["mtm_campaign","mtm_keyword","mtm_kwd","mtm_source","mtm_medium","mtm_content","mtm_cid","mtm_group","mtm_placement","pk_campaign","pk_kwd","_stg_debug","utm_source","utm_medium","utm_campaign","utm_term","utm_content","utm_id","utm_source_platform","utm_creative_format","utm_marketing_tactic","gtm_debug","_ga","_gl","gad","gad_campaignid","gad_source","gbraid","gclid","dclid","wbraid","fbclid","msclkid","hsa_acc","hsa_ad","hsa_cam","hsa_grp","hsa_kw","hsa_mt","hsa_net","hsa_src","hsa_tgt","hsa_ver","hsa_ol","hsa_la","_hsenc","_hsmi","__hssc","__hstc","__hsfp","hsCtaTracking","submissionGuid","li_fat_id"]';
