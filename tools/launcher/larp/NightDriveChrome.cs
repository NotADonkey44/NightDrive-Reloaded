using System;
using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Data;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Shapes;
using System.Windows.Interop;

// Night Drive's own window frame. The Windows title bar is removed so the palette
// runs to the edge of the window, and the standard caption buttons are replaced by
// ones drawn to match the launcher.
//
// Dragging, double-click to maximise or restore, right-click for the window menu and
// drag-to-snap still come from Windows: the bar is registered as the window's caption,
// so those behaviours are native rather than reimplemented. Only the buttons opt back
// into WPF input.
internal static class NightDriveChrome {
    internal const double CaptionHeight=34;

    // Windows 11 lets an application choose dark system accents and rounded corners.
    // Both are best effort: on older Windows the call fails and nothing changes.
    const int UseImmersiveDarkMode=20, WindowCornerPreference=33;
    const string MaximizeGlyph="M 0.5,0.5 L 9.5,0.5 L 9.5,9.5 L 0.5,9.5 Z";
    const string RestoreGlyph="M 2.5,0.5 L 9.5,0.5 L 9.5,7.5 M 0.5,2.5 L 7.5,2.5 L 7.5,9.5 L 0.5,9.5 Z";

    [DllImport("dwmapi.dll")]
    static extern int DwmSetWindowAttribute(IntPtr window,int attribute,ref int value,int size);

    [StructLayout(LayoutKind.Sequential)]
    internal struct NativePoint {internal int X,Y;internal NativePoint(int x,int y){X=x;Y=y;}}
    [StructLayout(LayoutKind.Sequential)]
    internal struct NativeRect {internal int Left,Top,Right,Bottom;internal NativeRect(int left,int top,int right,int bottom){Left=left;Top=top;Right=right;Bottom=bottom;}}
    [StructLayout(LayoutKind.Sequential)]
    internal struct MinMaxInfo {internal NativePoint Reserved,MaxSize,MaxPosition,MinTrackSize,MaxTrackSize;}
    [StructLayout(LayoutKind.Sequential)]
    struct MonitorInfo {internal int Size;internal NativeRect Monitor,Work;internal uint Flags;}
    [DllImport("user32.dll")]
    static extern IntPtr MonitorFromWindow(IntPtr window,uint flags);
    [DllImport("user32.dll",CharSet=CharSet.Auto)]
    [return:MarshalAs(UnmanagedType.Bool)]
    static extern bool GetMonitorInfo(IntPtr monitor,ref MonitorInfo info);
    [DllImport("user32.dll")]
    static extern IntPtr SendMessage(IntPtr window,int message,IntPtr wParam,IntPtr lParam);

    // WM_GETMINMAXINFO uses physical pixels relative to this monitor, not WPF
    // DIPs or the primary display. Respect taskbars on any edge and any monitor.
    internal static void ApplyWorkArea(ref MinMaxInfo bounds,NativeRect monitor,NativeRect work) {
        bounds.MaxPosition=new NativePoint(work.Left-monitor.Left,work.Top-monitor.Top);
        bounds.MaxSize=new NativePoint(work.Right-work.Left,work.Bottom-work.Top);
    }
    static IntPtr WindowMessage(IntPtr window,int message,IntPtr wParam,IntPtr lParam,ref bool handled) {
        if(message!=0x0024||lParam==IntPtr.Zero)return IntPtr.Zero;
        var monitor=MonitorFromWindow(window,2); // MONITOR_DEFAULTTONEAREST
        var info=new MonitorInfo {Size=Marshal.SizeOf<MonitorInfo>()};
        if(monitor==IntPtr.Zero||!GetMonitorInfo(monitor,ref info))return IntPtr.Zero;
        var bounds=Marshal.PtrToStructure<MinMaxInfo>(lParam);
        ApplyWorkArea(ref bounds,info.Monitor,info.Work);
        Marshal.StructureToPtr(bounds,lParam,false);
        // Preserve WPF's minimum tracking dimensions; only maximize geometry changes.
        handled=true;
        return IntPtr.Zero;
    }
    internal static void TestWorkAreas() {
        var monitor=new NativeRect(-2560,-200,0,1240);
        foreach(var work in new[]{new NativeRect(-2560,-200,0,1192),new NativeRect(-2512,-200,0,1240),new NativeRect(-2560,-152,0,1240),new NativeRect(-2560,-200,-48,1240),monitor}) {
            var bounds=new MinMaxInfo {MinTrackSize=new NativePoint(720,480)};
            ApplyWorkArea(ref bounds,monitor,work);
            if(bounds.MaxPosition.X+monitor.Left!=work.Left||bounds.MaxPosition.Y+monitor.Top!=work.Top||bounds.MaxSize.X!=work.Right-work.Left||bounds.MaxSize.Y!=work.Bottom-work.Top||bounds.MinTrackSize.X!=720||bounds.MinTrackSize.Y!=480)throw new Exception("Maximized chrome does not respect monitor work area.");
        }
        // Exercise the installed hook on a real HWND, without showing a window or
        // altering the user's launcher. Synthetic cases above cover other displays.
        var window=new Window {Content=new Grid(),ShowInTaskbar=false};Attach(window);
        IntPtr data=Marshal.AllocHGlobal(Marshal.SizeOf<MinMaxInfo>());
        try {
            IntPtr handle=new WindowInteropHelper(window).EnsureHandle();
            var info=new MonitorInfo {Size=Marshal.SizeOf<MonitorInfo>()};
            if(!GetMonitorInfo(MonitorFromWindow(handle,2),ref info))throw new Exception("Cannot read monitor work area for chrome test.");
            Marshal.StructureToPtr(new MinMaxInfo(),data,false);
            SendMessage(handle,0x0024,IntPtr.Zero,data);
            var actual=Marshal.PtrToStructure<MinMaxInfo>(data);
            if(actual.MaxPosition.X!=info.Work.Left-info.Monitor.Left||actual.MaxPosition.Y!=info.Work.Top-info.Monitor.Top||actual.MaxSize.X!=info.Work.Right-info.Work.Left||actual.MaxSize.Y!=info.Work.Bottom-info.Work.Top)throw new Exception("Native maximize hook did not apply the monitor work area.");
        } finally {Marshal.FreeHGlobal(data);window.Close();}
    }

    static readonly Brush BarFill=Bgr(0x07,0x10,0x18), BarLine=Bgr(0x14,0x26,0x2F);
    static readonly Brush Accent=Bgr(0xFF,0x7A,0x5C), BarText=Bgr(0x7C,0x95,0x9D);
    static readonly Brush HoverFill=Bgr(0x18,0x33,0x3E), CloseHover=Bgr(0xC4,0x2B,0x1C);
    static Style captionStyle;

    static Brush Bgr(byte r,byte g,byte b) {
        var brush=new SolidColorBrush(Color.FromRgb(r,g,b));
        brush.Freeze();
        return brush;
    }

    internal static void Attach(Window view) {
        view.WindowStyle=WindowStyle.None;
        view.ResizeMode=ResizeMode.CanResize;

        var bar=BuildBar(view);
        var content=view.Content as UIElement;
        if(content==null)throw new InvalidOperationException("The launcher shell has no content to frame.");
        view.Content=null;
        var root=new DockPanel {LastChildFill=true};
        DockPanel.SetDock(bar,Dock.Top);
        root.Children.Add(bar);
        root.Children.Add(content);
        view.Content=root;

        System.Windows.Shell.WindowChrome.SetWindowChrome(view,new System.Windows.Shell.WindowChrome {
            // Registering the strip as the caption is what keeps dropping, snapping
            // and the window menu native. A height of zero would require handling all
            // of that by hand and would lose snap layouts.
            CaptionHeight=CaptionHeight,
            ResizeBorderThickness=new Thickness(6),
            GlassFrameThickness=new Thickness(0),
            CornerRadius=new CornerRadius(0),
            UseAeroCaptionButtons=false
        });

        view.SourceInitialized+=(s,e)=>{
            var handle=new System.Windows.Interop.WindowInteropHelper(view).Handle;
            if(handle==IntPtr.Zero)return;
            var source=HwndSource.FromHwnd(handle);
            if(source!=null)source.AddHook(WindowMessage);
            int dark=1;
            try {DwmSetWindowAttribute(handle,UseImmersiveDarkMode,ref dark,sizeof(int));} catch(Exception) {}
            int round=2;
            try {DwmSetWindowAttribute(handle,WindowCornerPreference,ref round,sizeof(int));} catch(Exception) {}
        };
    }

    static Border BuildBar(Window view) {
        var buttons=new StackPanel {Orientation=Orientation.Horizontal,VerticalAlignment=VerticalAlignment.Center,Margin=new Thickness(0,0,6,0)};
        var minimise=Glyph("Minimize","M 0.5,5.5 L 9.5,5.5",HoverFill,()=>view.WindowState=WindowState.Minimized);
        var maximise=Glyph("Maximize",MaximizeGlyph,HoverFill,()=>view.WindowState=view.WindowState==WindowState.Maximized?WindowState.Normal:WindowState.Maximized);
        var close=Glyph("Close","M 0.5,0.5 L 9.5,9.5 M 9.5,0.5 L 0.5,9.5",CloseHover,()=>view.Close());
        buttons.Children.Add(minimise);
        buttons.Children.Add(maximise);
        buttons.Children.Add(close);

        // The glyph has to follow the state, otherwise a maximised window keeps
        // offering to maximise.
        var glyph=(Path)maximise.Content;
        view.StateChanged+=(s,e)=>{
            bool maximised=view.WindowState==WindowState.Maximized;
            glyph.Data=Geometry.Parse(maximised?RestoreGlyph:MaximizeGlyph);
            AutomationProperties.SetName(maximise,maximised?"Restore":"Maximize");
            maximise.ToolTip=maximised?"Restore":"Maximize";
        };

        var brand=new StackPanel {Orientation=Orientation.Horizontal,VerticalAlignment=VerticalAlignment.Center,Margin=new Thickness(16,0,0,0)};
        brand.Children.Add(new Ellipse {Width=6,Height=6,Fill=Accent,VerticalAlignment=VerticalAlignment.Center});
        brand.Children.Add(new TextBlock {
            Text="Night Drive Launcher",FontSize=11,FontWeight=FontWeights.SemiBold,
            Foreground=BarText,VerticalAlignment=VerticalAlignment.Center,
            Margin=new Thickness(9,0,0,0),TextWrapping=TextWrapping.NoWrap
        });

        var row=new DockPanel {LastChildFill=true};
        DockPanel.SetDock(buttons,Dock.Right);
        row.Children.Add(buttons);
        row.Children.Add(brand);

        return new Border {
            Height=CaptionHeight,Background=BarFill,
            BorderBrush=BarLine,BorderThickness=new Thickness(0,0,0,1),
            Child=row
        };
    }

    static Button Glyph(string name,string data,Brush hover,Action act) {
        var path=new Path {
            Data=Geometry.Parse(data),StrokeThickness=1,SnapsToDevicePixels=true,
            HorizontalAlignment=HorizontalAlignment.Center,VerticalAlignment=VerticalAlignment.Center
        };
        // The stroke follows the button's Foreground so the hover state lightens the
        // glyph as well as the background.
        path.SetBinding(Shape.StrokeProperty,new Binding("Foreground") {
            RelativeSource=new RelativeSource(RelativeSourceMode.FindAncestor,typeof(Button),1)
        });

        var button=new Button {
            Content=path,Style=CaptionStyle(),Tag=hover,
            Focusable=false,IsTabStop=false,ToolTip=name
        };
        AutomationProperties.SetName(button,name);
        button.Click+=(s,e)=>act();
        // Only the buttons rejoin WPF input; the rest of the strip stays a caption.
        System.Windows.Shell.WindowChrome.SetIsHitTestVisibleInChrome(button,true);
        return button;
    }

    static Style CaptionStyle() {
        if(captionStyle==null) {
            const string template=@"
<Style xmlns=""http://schemas.microsoft.com/winfx/2006/xaml/presentation""
       xmlns:x=""http://schemas.microsoft.com/winfx/2006/xaml"" TargetType=""Button"">
  <Setter Property=""Width"" Value=""44""/>
  <Setter Property=""Height"" Value=""28""/>
  <Setter Property=""Background"" Value=""Transparent""/>
  <Setter Property=""Foreground"" Value=""#C7DBDF""/>
  <Setter Property=""Cursor"" Value=""Arrow""/>
  <Setter Property=""Template"">
    <Setter.Value>
      <ControlTemplate TargetType=""Button"">
        <Border x:Name=""bg"" Background=""{TemplateBinding Background}"" CornerRadius=""6"">
          <ContentPresenter HorizontalAlignment=""Center"" VerticalAlignment=""Center""/>
        </Border>
        <ControlTemplate.Triggers>
          <Trigger Property=""IsMouseOver"" Value=""True"">
            <Setter TargetName=""bg"" Property=""Background"" Value=""{Binding Tag, RelativeSource={RelativeSource TemplatedParent}}""/>
            <Setter Property=""Foreground"" Value=""#FFFFFF""/>
          </Trigger>
          <Trigger Property=""IsPressed"" Value=""True"">
            <Setter TargetName=""bg"" Property=""Opacity"" Value=""0.78""/>
          </Trigger>
        </ControlTemplate.Triggers>
      </ControlTemplate>
    </Setter.Value>
  </Setter>
</Style>";
            captionStyle=(Style)XamlReader.Parse(template);
            captionStyle.Seal();
        }
        return captionStyle;
    }
}
