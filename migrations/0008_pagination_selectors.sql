-- CSS selectors of pagination wrappers. The links inside one lead to the
-- other pages of a list; the crawler follows only the first few of them.
--
-- Existing sites get the same list a new site starts with
-- (`DEFAULT_PAGINATION_SELECTORS` in src/site.rs).
ALTER TABLE sites ADD COLUMN pagination_selectors TEXT NOT NULL DEFAULT '[]';

UPDATE sites SET pagination_selectors = '[".pagination",".f3-widget-paginator",".tx-indexedsearch-browsebox",".kesearch_pagebrowser",".page-numbers",".wp-pagenavi"]';
