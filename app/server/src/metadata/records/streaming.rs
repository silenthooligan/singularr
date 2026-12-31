use super::{WatchProvider, arr, image, text};
use crate::metadata::record::{WatchAccess, WatchOffer, WatchService};
use serde_json::Value;

const ACCESS: [(&str, WatchAccess); 3] = [
    ("flatrate", WatchAccess::Subscription),
    ("free", WatchAccess::Free),
    ("ads", WatchAccess::AdSupported),
];

// TMDB lists subscriptions sold by another platform as separate providers.
// Only strip an explicit distribution suffix; brand words such as "Network" are significant.
fn channel_brand(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    for suffix in [
        " amazon channel",
        " apple tv channel",
        " roku premium channel",
    ] {
        if lower.ends_with(suffix) && name.len() > suffix.len() {
            return name[..name.len() - suffix.len()].trim_end();
        }
    }
    name
}

// Provider IDs identify products rather than spelling variants. An unlisted brand is
// grouped only by its exact name after removing a known distributor suffix.
struct Brand {
    name: &'static str,
    direct: &'static [i64],
    editions: &'static [i64],
    aliases: &'static [&'static str],
    // The base provider's published TMDB artwork for channel-only listings.
    logo: &'static str,
}
const BRANDS: &[Brand] = &[
    Brand {
        name: "Paramount+",
        logo: "/pkx3klJlwW5JdtaulvDx6hDNtch.png",
        direct: &[531],
        editions: &[582, 633, 1853, 2303, 2304, 2616],
        aliases: &[
            "Paramount Plus",
            "Paramount Plus Essential",
            "Paramount Plus Premium",
            "Paramount Plus Basic with Ads",
        ],
    },
    Brand {
        name: "STARZ",
        logo: "/h25xjouKmiSmFiiqw0aDXbxGZo7.png",
        direct: &[43],
        editions: &[634, 1794, 1855],
        aliases: &[],
    },
    Brand {
        name: "Netflix",
        logo: "/rK1KljqmbvO9HQa1PBFLILWah72.png",
        direct: &[8],
        editions: &[1796],
        aliases: &["Netflix Standard with Ads"],
    },
    Brand {
        name: "Prime Video",
        logo: "/gMZdpavHmxFNnLpMHwVxfqeux2g.png",
        direct: &[9, 119],
        editions: &[2100],
        aliases: &["Amazon Prime Video", "Amazon Prime Video with Ads"],
    },
    Brand {
        name: "Disney+",
        logo: "/5eZ872CghnHFLB1j8grszbrx0dx.png",
        direct: &[122, 337],
        editions: &[],
        aliases: &["Disney Plus"],
    },
    Brand {
        name: "HBO Max",
        logo: "/skypuy7SXuugIQeYg0IglmzoKaS.png",
        direct: &[1899],
        editions: &[1825, 2284],
        aliases: &[],
    },
];

fn service_name(id: Option<i64>, name: &str) -> &str {
    let base = channel_brand(name);
    if let Some(brand) = id.and_then(|id| {
        BRANDS
            .iter()
            .find(|b| b.direct.contains(&id) || b.editions.contains(&id))
    }) {
        return brand.name;
    }
    BRANDS
        .iter()
        .find(|b| {
            b.name.eq_ignore_ascii_case(base)
                || b.aliases.iter().any(|a| a.eq_ignore_ascii_case(base))
        })
        .map_or(base, |b| b.name)
}

fn logo(service: &WatchService, regions: &serde_json::Map<String, Value>) -> Option<String> {
    if let Some(brand) = BRANDS.iter().find(|b| b.name == service.name) {
        let direct = |id: Option<i64>| id.is_some_and(|id| brand.direct.contains(&id));
        if let Some(logo) = service
            .offers
            .iter()
            .filter(|o| direct(o.provider_id))
            .find_map(|o| o.logo.clone())
        {
            return Some(logo);
        }
        // Artwork can be shared across regions. No offer crosses a region boundary.
        if let Some(logo) = regions
            .values()
            .flat_map(|region| ACCESS.iter().flat_map(move |(key, _)| arr(region, key)))
            .filter(|p| direct(p["provider_id"].as_i64()))
            .find_map(|p| image(p, "logo_path"))
        {
            return Some(logo);
        }
        return Some(brand.logo.to_owned());
    }
    service
        .offers
        .iter()
        .filter(|o| o.logo.is_some())
        .min_by_key(|o| {
            if o.name.eq_ignore_ascii_case(&service.name) {
                0
            } else if channel_brand(&o.name) == o.name {
                1
            } else {
                2
            }
        })
        .and_then(|o| o.logo.clone())
}

pub(super) fn availability(
    raw: &Value,
    region: &str,
) -> (Vec<WatchProvider>, Vec<WatchService>, Option<String>) {
    let Some(regions) = raw["watch/providers"]["results"].as_object() else {
        return Default::default();
    };
    let Some((_, entry)) = regions
        .iter()
        .find(|(code, _)| code.eq_ignore_ascii_case(region))
    else {
        return Default::default();
    };
    let mut flat = Vec::<WatchProvider>::new();
    let mut services = Vec::<WatchService>::new();
    for (key, access) in ACCESS {
        for p in arr(entry, key) {
            let Some(name) = text(p, "provider_name") else {
                continue;
            };
            let id = p["provider_id"].as_i64();
            let art = image(p, "logo_path");
            if !flat.iter().any(|o| o.name == name) {
                flat.push(WatchProvider {
                    name: name.clone(),
                    logo: art.clone(),
                });
            }
            let brand = service_name(id, &name);
            let index = services
                .iter()
                .position(|s| s.name.eq_ignore_ascii_case(brand))
                .unwrap_or_else(|| {
                    services.push(WatchService {
                        name: brand.to_owned(),
                        logo: None,
                        offers: Vec::new(),
                    });
                    services.len() - 1
                });
            let service = &mut services[index];
            let offer = service
                .offers
                .iter_mut()
                .find(|o| match (o.provider_id, id) {
                    (Some(a), Some(b)) => a == b,
                    _ => o.name.eq_ignore_ascii_case(&name),
                });
            if let Some(offer) = offer {
                if !offer.access.contains(&access) {
                    offer.access.push(access);
                }
                if offer.logo.is_none() {
                    offer.logo = art;
                }
                if offer.provider_id.is_none() {
                    offer.provider_id = id;
                }
            } else {
                service.offers.push(WatchOffer {
                    provider_id: id,
                    name,
                    logo: art,
                    access: vec![access],
                });
            }
        }
    }
    for service in &mut services {
        service.logo = logo(service, regions);
    }
    let link = text(entry, "link").filter(|s| s.starts_with("https://www.themoviedb.org/"));
    (flat, services, link)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn regional_tiers_and_channels_keep_their_offers_under_one_service() {
        let p = |id, name, logo| json!({"provider_id":id,"provider_name":name,"logo_path":logo});
        let premium = p(2303, "Paramount Plus Premium", "/premium.png");
        let channel = p(582, "Paramount+ Amazon Channel", "/channel.png");
        let independent = p(9999, "Paramount Network", "/network.png");
        let other = p(8888, "Cinema Amazon Channel", "/retail.png");
        let direct = p(8889, "Cinema", "/cinema.png");
        let raw = json!({"watch/providers":{"results":{
          "US":{"flatrate":[channel,premium,independent,other,direct],"ads":[premium],"free":[p(2616,"Paramount Plus Essential","/e.png")],
                "buy":[p(8,"Purchase only","/no.png")],"link":"https://www.themoviedb.org/movie/1/watch"},
          "GB":{"flatrate":[p(531,"Paramount Plus","/brand.png"),p(77,"Other region","/foreign.png")]}}}});
        let (flat, groups, link) = availability(&raw, "us");
        assert_eq!(flat.len(), 6);
        assert!(link.is_some());
        assert_eq!(
            groups.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["Paramount+", "Paramount Network", "Cinema"]
        );
        assert_eq!(groups[0].offers.len(), 3);
        assert_eq!(groups[0].logo.as_deref(), Some("/brand.png"));
        assert_eq!(
            groups[0].offers[1].access,
            [WatchAccess::Subscription, WatchAccess::AdSupported]
        );
        assert_eq!(groups[0].offers[2].provider_id, Some(2616));
        assert_eq!(groups[2].logo.as_deref(), Some("/cinema.png"));
        assert!(availability(&raw, "CA").1.is_empty());
        let only_channel = json!({"watch/providers":{"results":{"US":{"flatrate":[channel]}}}});
        let one = availability(&only_channel, "US").1;
        assert_eq!(one[0].logo.as_deref(), Some(BRANDS[0].logo));
        assert_eq!(one[0].offers.len(), 1);
        assert_eq!(one[0].offers[0].provider_id, Some(582));
        assert_eq!(service_name(Some(1796), "Localized ad tier"), "Netflix");
        assert_eq!(service_name(Some(175), "Netflix Kids"), "Netflix Kids");
        assert_eq!(service_name(None, "Cinema Plus"), "Cinema Plus");
        assert_eq!(
            service_name(None, "Prime Video Cinema"),
            "Prime Video Cinema"
        );
    }
}
