using System.Drawing.Drawing2D;
using System.Runtime.InteropServices;

namespace FDMixer;

internal sealed class TrayMenu : ContextMenuStrip
{
    [DllImport("dwmapi.dll")]
    static extern int DwmSetWindowAttribute(IntPtr hwnd,int attribute,ref int value,int size);

    const int TextInset=11;
    const TextFormatFlags TextStyle=TextFormatFlags.Left|TextFormatFlags.VerticalCenter|
        TextFormatFlags.NoPadding|TextFormatFlags.SingleLine|TextFormatFlags.NoPrefix;

    public TrayMenu(Action show,Action quit)
    {
        AutoSize=true;
        ShowImageMargin=false;
        ShowCheckMargin=false;
        ShowItemToolTips=false;
        BackColor=Color.FromArgb(40,44,53);
        ForeColor=Color.FromArgb(242,245,250);
        Renderer=new TrayRenderer();
        Items.Add(new ToolStripMenuItem("打开 FDR Flow",null,(_,_)=>show()){Name="open"});
        Items.Add(new ToolStripMenuItem("退出并恢复音频",null,(_,_)=>quit()){Name="exit"});
        SizeMenu();
    }
    void SizeMenu()
    {
        int Px(int value)=>(int)Math.Round(value*DeviceDpi/96d);
        Padding=Padding.Empty;
        int width=Items.OfType<ToolStripMenuItem>().Max(item=>
            TextRenderer.MeasureText(item.Text,item.Font,Size.Empty,TextStyle).Width)+2*Px(TextInset);
        int height=Math.Max(Px(32),Font.Height+Px(12));
        // The dropdown owns its preferred height, including the WinForms frame.
        // Only size the two rows. Their divider is painted inside the first row.
        SuspendLayout();
        try
        {
            // Constrain width only. ContextMenuStrip otherwise adds a shortcut gutter.
            MaximumSize=new Size(width,0);
            MinimumSize=new Size(width,0);
            foreach(ToolStripItem item in Items)
            {
                item.AutoSize=false;
                item.Margin=Padding.Empty;
                item.Size=new Size(width,height);
            }
        }
        finally {ResumeLayout(true);}
    }
    protected override void OnHandleCreated(EventArgs e)
    {
        base.OnHandleCreated(e);
        int rounded=2,dark=1;
        DwmSetWindowAttribute(Handle,20,ref dark,4);
        DwmSetWindowAttribute(Handle,33,ref rounded,4);
        SizeMenu();
    }
    protected override void OnDpiChangedAfterParent(EventArgs e)
    {
        base.OnDpiChangedAfterParent(e);
        SizeMenu();
    }

    // WinForms can reserve a trailing gutter even with image margins disabled.
    // Keep a common left edge for both labels and symmetric highlight margins.
    protected override void OnPaint(PaintEventArgs e)
    {
        base.OnPaint(e);
        var g=e.Graphics;
        float scale=DeviceDpi/96f;
        int width=ClientSize.Width;
        int textInset=(int)Math.Round(TextInset*scale);
        int edge=(int)Math.Round(4*scale);
        using var divider=new SolidBrush(Color.FromArgb(64,69,80));
        foreach(ToolStripItem item in Items)
        {
            var bounds=new Rectangle(0,item.Bounds.Top,width,item.Height);
            if(item.Selected||item.Pressed)
            {
                var highlight=Rectangle.Inflate(bounds,-edge,-(int)Math.Round(3*scale));
                int d=(int)Math.Round(8*scale);
                using var path=new GraphicsPath();
                path.AddArc(highlight.Left,highlight.Top,d,d,180,90);
                path.AddArc(highlight.Right-d,highlight.Top,d,d,270,90);
                path.AddArc(highlight.Right-d,highlight.Bottom-d,d,d,0,90);
                path.AddArc(highlight.Left,highlight.Bottom-d,d,d,90,90);
                path.CloseFigure();
                using var fill=new SolidBrush(item.Pressed?Color.FromArgb(52,57,67):Color.FromArgb(61,67,79));
                var smoothing=g.SmoothingMode;
                g.SmoothingMode=SmoothingMode.AntiAlias;
                g.FillPath(fill,path);
                g.SmoothingMode=smoothing;
            }
            if(item.Name=="open")g.FillRectangle(divider,edge,bounds.Bottom-1,width-2*edge,1);
            var textBounds=Rectangle.Inflate(bounds,-textInset,0);
            TextRenderer.DrawText(g,item.Text,item.Font,textBounds,ForeColor,TextStyle);
        }
    }

    // Invalidate the gutter too when the highlighted row changes.
    protected override void OnInvalidated(InvalidateEventArgs e)
    {
        base.OnInvalidated(e);
        if(e.InvalidRect.Width<ClientSize.Width && e.InvalidRect.Height>0 && IsHandleCreated)
            Invalidate(new Rectangle(0,e.InvalidRect.Top,ClientSize.Width,e.InvalidRect.Height));
    }

    sealed class TrayRenderer : ToolStripRenderer
    {
        protected override void OnRenderToolStripBackground(ToolStripRenderEventArgs e)
            =>e.Graphics.Clear(e.ToolStrip.BackColor);
        protected override void OnRenderToolStripBorder(ToolStripRenderEventArgs e)
        {
            using var outline=new Pen(Color.FromArgb(71,76,88));
            e.Graphics.DrawRectangle(outline,0,0,e.ToolStrip.Width-1,e.ToolStrip.Height-1);
        }
        protected override void OnRenderItemText(ToolStripItemTextRenderEventArgs e) { }
    }
}
