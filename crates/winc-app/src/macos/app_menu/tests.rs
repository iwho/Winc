//! `app_menu` 的测试：向一个公开的 `NSObject` 子类添加方法后只生效一次，并用类型编码调用
//! 验证参数与返回值；文件、目录和网址交给回调时只保留文件路径。

use super::*;

#[test]
fn opened_urls_reach_the_handler_as_targets() {
    use crate::cli::Target;
    use std::sync::Mutex;
    static OPENED: Mutex<Vec<Target>> = Mutex::new(Vec::new());

    // 测试中没有 `winit` 的委托：只登记回调，方法加在另一个公开的 `NSObject` 子类上。
    on_open_files(|targets| OPENED.lock().unwrap().extend(targets));
    let class = AnyClass::get(c"NSByteCountFormatter").unwrap();
    let selector = sel!(application:openURLs:);
    assert!(class.instance_method(selector).is_none());
    assert!(add_open_urls(class, open_urls));
    assert!(!add_open_urls(class, open_urls));

    // 一个文件、一个带空格的目录、一个 `winc://` 链接、一个其他网址（跳过）。
    let file = super::super::files::file_url(Path::new("/tmp/a.txt"), false).unwrap();
    let dir = super::super::files::file_url(Path::new("/tmp/b c"), true).unwrap();
    // SAFETY: `class` 的实例已有刚添加的方法，按其类型编码 `v@:@@` 调用，NSApplication 传 nil；
    // 网址和数组由 `URLWithString:`、`arrayWithObjects:count:` 返回自动释放的对象，在本块内
    // 有效；`objects` 的指针和长度描述四个有效的对象。`new` 创建的对象用完后 `release`。
    unsafe {
        let url = |text: &str| -> *mut AnyObject {
            let text = super::super::files::ns_string(text).unwrap();
            msg_send![class!(NSURL), URLWithString: &*text]
        };
        let objects: [*mut AnyObject; 4] = [
            Retained::as_ptr(&file).cast_mut(),
            Retained::as_ptr(&dir).cast_mut(),
            url("winc://file/tmp/c%20d.rs:3:2"),
            url("https://example.com"),
        ];
        let urls: *mut AnyObject =
            msg_send![class!(NSArray), arrayWithObjects: objects.as_ptr(), count: 4usize];
        let object: *mut AnyObject = msg_send![class, new];
        let null = std::ptr::null_mut::<AnyObject>();
        let () = msg_send![object, application: null, openURLs: urls];
        let () = msg_send![object, release];
    }
    let at = |path: &str, line: Option<usize>, col: Option<usize>| Target {
        path: PathBuf::from(path),
        pos: line.map(|line: usize| {
            let col = col.map(|col: usize| col + 1);
            winc_editor::goto::TargetPos::point(line as i64 + 1, col)
        }),
    };
    assert_eq!(
        *OPENED.lock().unwrap(),
        [
            at("/tmp/a.txt", None, None),
            at("/tmp/b c", None, None),
            at("/tmp/c d.rs", Some(2), Some(1)),
        ]
    );
}

#[test]
fn app_menu_brand_name_and_titles_preserve_classic_and_use_krabo() {
    use winc_layout::AboutBrand;

    assert_eq!(app_menu_name("Winc", AboutBrand::Winc), "Winc");
    assert_eq!(app_menu_name("winc-ade", AboutBrand::Winc), "winc-ade");
    assert_eq!(app_menu_name("winc-ade", AboutBrand::Krabo), "Krabo");
    assert_eq!(app_menu_name("krabo", AboutBrand::Krabo), "Krabo");

    let about_standard = app_menu_title("orderFrontStandardAboutPanel:", "Krabo");
    let about_custom = app_menu_title("wincOpenAbout:", "Krabo");
    assert_eq!(about_standard, about_custom);
    assert!(about_custom.as_deref().is_some_and(|t| t.contains("Krabo")));
    assert!(
        app_menu_title("hide:", "Krabo")
            .as_deref()
            .is_some_and(|t| t.contains("Krabo"))
    );
    assert!(
        app_menu_title("terminate:", "Krabo")
            .as_deref()
            .is_some_and(|t| t.contains("Krabo"))
    );
    assert!(
        app_menu_title("orderFrontStandardAboutPanel:", "Winc")
            .as_deref()
            .is_some_and(|t| t.contains("Winc"))
    );
    assert!(
        app_menu_title("wincInstallCommand:", "Krabo")
            .as_deref()
            .is_some_and(|t| t.contains("krabo"))
    );
    assert!(
        app_menu_title("wincInstallCommand:", "Winc")
            .as_deref()
            .is_some_and(|t| t.contains("winc"))
    );
}

#[test]
fn rewire_and_localize_app_menu_updates_about_entry_for_krabo() {
    use winc_layout::AboutBrand;

    // SAFETY: 测试在独立 `NSMenu` / `NSMenuItem` 上调用公开 AppKit 方法；`alloc` / `init`
    // 创建的对象交由 `Retained` 或菜单持有，测试结束前释放。
    unsafe {
        let menu_title = super::super::files::ns_string("App").unwrap();
        let menu: *mut AnyObject = msg_send![class!(NSMenu), alloc];
        let menu: Retained<AnyObject> =
            Retained::from_raw(msg_send![menu, initWithTitle: &*menu_title]).unwrap();

        let add = |title: &str, action: &CStr| -> Retained<AnyObject> {
            let t = super::super::files::ns_string(title).unwrap();
            let k = super::super::files::ns_string("").unwrap();
            let item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
            let item: Retained<AnyObject> = Retained::from_raw(msg_send![
                item,
                initWithTitle: &*t,
                action: Sel::register(action),
                keyEquivalent: &*k
            ])
            .unwrap();
            let () = msg_send![&*menu, addItem: &*item];
            item
        };

        let about = add("About winc-ade", c"orderFrontStandardAboutPanel:");
        let hide = add("Hide winc-ade", c"hide:");
        let quit = add("Quit winc-ade", c"terminate:");

        let target: Retained<AnyObject> =
            Retained::from_raw(msg_send![class!(NSObject), new]).unwrap();
        assert!(rewire_about_item(&menu, &target));
        assert!(!rewire_about_item(&menu, &target));

        let actual_action: Option<Sel> = msg_send![&*about, action];
        let actual_target: *mut AnyObject = msg_send![&*about, target];
        assert_eq!(actual_action, Some(Sel::register(ABOUT_ACTION)));
        assert_eq!(actual_target, Retained::as_ptr(&target).cast_mut());

        localize_app_menu_with_name(&menu, std::ptr::null_mut(), "winc-ade", AboutBrand::Krabo);
        let item_title = |item: &AnyObject| -> String {
            let title: *mut AnyObject = msg_send![item, title];
            rust_string(title.as_ref().unwrap()).unwrap()
        };
        assert_eq!(
            item_title(&about),
            winc_i18n::t!("menu-about", name = "Krabo")
        );
        assert_eq!(
            item_title(&hide),
            winc_i18n::t!("menu-hide", name = "Krabo")
        );
        assert_eq!(
            item_title(&quit),
            winc_i18n::t!("menu-quit", name = "Krabo")
        );

        // 确认经典 Winc 品牌不受污染。
        localize_app_menu_with_name(&menu, std::ptr::null_mut(), "Winc", AboutBrand::Winc);
        assert_eq!(
            item_title(&about),
            winc_i18n::t!("menu-about", name = "Winc")
        );
        assert_eq!(item_title(&hide), winc_i18n::t!("menu-hide", name = "Winc"));
        assert_eq!(item_title(&quit), winc_i18n::t!("menu-quit", name = "Winc"));
    }
}
