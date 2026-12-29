//! Append immutable report pages on demand. Existing rows own local edit
//! state, so expanding the list must not remount them.
use leptos::prelude::*;
use sp42_ui::{Button, ButtonProps};

const PAGE_SIZE: usize = 30;

fn window(page: usize, total: usize) -> std::ops::Range<usize> {
    let start = page.saturating_mul(PAGE_SIZE).min(total);
    start..start.saturating_add(PAGE_SIZE).min(total)
}

pub(crate) fn paged_rows<T: Clone + Send + Sync + 'static>(
    rows: Vec<T>,
    render: impl Fn(T) -> AnyView + Send + Sync + 'static,
) -> AnyView {
    let total = rows.len();
    if total <= PAGE_SIZE {
        return rows.into_iter().map(render).collect_view().into_any();
    }
    let pages = RwSignal::new(1usize);
    let last = total.div_ceil(PAGE_SIZE);
    let data = StoredValue::new((rows, render));
    view! {
        <For
            each=move || 0..pages.get()
            key=|page| *page
            children=move |page| data.with_value(|(rows, render)| {
                rows[window(page, total)].iter().cloned().map(render).collect_view()
            })
        />
        {move || {
            let shown = window(pages.get() - 1, total).end;
            (shown < total).then(|| Button(ButtonProps::new(format!("Show more ({shown} of {total})"))
                .on_click(move |_| pages.update(|count| *count = (*count + 1).min(last)))))
        }}
    }.into_any()
}

#[cfg(test)]
mod tests {
    use super::{PAGE_SIZE, window};
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn report_windows_reach_every_row_exactly_once() {
        for count in [0usize, 1, 30, 31, 90, 101, 200] {
            let pages = count.div_ceil(PAGE_SIZE);
            let indices = (0..pages).flat_map(|page| window(page, count));
            assert!(indices.eq(0..count));
            assert!(window(pages, count).is_empty());
        }
    }
}
